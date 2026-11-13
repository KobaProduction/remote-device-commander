// @vitest-environment node
// biome-ignore lint/correctness/noNodejsModules: Owned loopback servers exercise real Fetch redirect behavior.
import { createServer, type Server } from "node:http";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createSameOriginFetch } from "./transport.ts";

async function listen(server: Server): Promise<string> {
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      server.off("error", reject);
      resolve();
    });
  });
  const address = server.address();
  if (address === null || typeof address === "string") {
    throw new Error("Expected an owned loopback TCP listener");
  }
  return `http://127.0.0.1:${address.port}`;
}

async function close(server: Server): Promise<void> {
  if (!server.listening) {
    return;
  }
  await new Promise<void>((resolve, reject) => {
    server.close((error) => {
      if (error) {
        reject(error);
      } else {
        resolve();
      }
    });
  });
}

const ORIGIN = "http://127.0.0.1:5173";
describe("same-origin browser transport", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });
  it("sends HttpOnly-session cookies through same-origin credentials", async () => {
    const sent: Request[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn((request: Request) => {
        sent.push(request);
        return Promise.resolve(new Response("{}"));
      }),
    );
    await createSameOriginFetch(ORIGIN)(
      new Request(`${ORIGIN}/api/v1/devices`, { credentials: "omit" }),
    );
    expect(sent[0]?.credentials).toBe("same-origin");
  });
  it("rejects another origin before any network I/O", async () => {
    const fetch = vi.fn();
    vi.stubGlobal("fetch", fetch);
    await expect(
      createSameOriginFetch(ORIGIN)(
        new Request("https://other.invalid/api/v1/devices"),
      ),
    ).rejects.toThrow("same origin");
    expect(fetch).not.toHaveBeenCalled();
  });
  it("rejects a real local302 before issuing cross-origin HTTP I/O", async () => {
    let sourceHits = 0;
    let targetHits = 0;
    let targetOrigin = "";
    const target = createServer((_request, response) => {
      targetHits += 1;
      response.writeHead(200).end("unexpected redirect target");
    });
    const source = createServer((_request, response) => {
      sourceHits += 1;
      response
        .writeHead(302, { Location: `${targetOrigin}/redirect-target` })
        .end();
    });
    try {
      targetOrigin = await listen(target);
      const sourceOrigin = await listen(source);
      let rejected = false;
      try {
        await createSameOriginFetch(sourceOrigin)(
          new Request(`${sourceOrigin}/api/v1/devices`, { redirect: "follow" }),
        );
      } catch {
        rejected = true;
      }
      expect({ sourceHits, targetHits, rejected }).toEqual({
        sourceHits: 1,
        targetHits: 0,
        rejected: true,
      });
    } finally {
      await Promise.all([close(source), close(target)]);
    }
  });
  it("preserves cancellation and does not convert failures to success", async () => {
    const controller = new AbortController();
    controller.abort();
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.reject(new DOMException("Aborted", "AbortError"))),
    );
    await expect(
      createSameOriginFetch(ORIGIN)(
        new Request(`${ORIGIN}/api/v1/devices`, { signal: controller.signal }),
      ),
    ).rejects.toMatchObject({ name: "AbortError" });
  });
});
