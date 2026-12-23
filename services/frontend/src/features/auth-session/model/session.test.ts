import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useBrowserAccount } from "./session.ts";

const session = {
  issuer: "https://identity.invalid",
  subject: "user",
  display_name: null,
  csrf_token: "a".repeat(43),
};
function reply(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

describe("browser account lifecycle", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    vi.unstubAllGlobals();
  });
  it("expires an authenticated session after a 401 without retaining credentials", async () => {
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValueOnce(reply(session))
        .mockResolvedValueOnce(reply(null, 401)),
    );
    const account = useBrowserAccount();
    await account.refresh();
    expect(account.csrfToken).toBe(session.csrf_token);
    await account.refresh();
    expect(account.state.kind).toBe("unauthenticated");
    expect(account.csrfToken).toBeNull();
    expect(account.expired).toBe(true);
  });
  it("retains a valid session during temporary network failure", async () => {
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValueOnce(reply(session))
        .mockRejectedValueOnce(new Error("offline")),
    );
    const account = useBrowserAccount();
    await account.refresh();
    await account.refresh();
    expect(account.state.kind).toBe("authenticated");
    expect(account.expired).toBe(false);
  });
  it("does not resurrect a session from an in-flight response after expiration", async () => {
    let resolve: ((response: Response) => void) | undefined;
    vi.stubGlobal(
      "fetch",
      vi.fn().mockImplementation(
        () =>
          new Promise<Response>((done) => {
            resolve = done;
          }),
      ),
    );
    const account = useBrowserAccount();
    const pending = account.refresh();
    account.expire();
    resolve?.(reply(session));
    await pending;
    expect(account.state.kind).toBe("unauthenticated");
  });
});
