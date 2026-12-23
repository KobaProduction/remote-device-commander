import { createPinia, setActivePinia } from "pinia";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useDeviceInventory } from "./inventory.ts";

const DEVICE = {
  device_uuid: "00000000-0000-4000-8000-000000000001",
  label: "Test-only device",
  alias: null,
  client_version: null,
  release_channel: null,
  platform: { os: "linux", architecture: "aarch64" },
  enrollment_status: "approved",
  connectivity: "online",
  control_enabled: true,
  last_seen_at: null,
  connection_generation: "18446744073709551615",
  capabilities: { terminal: true, files: true, http_proxy: false },
};
function response(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}
describe("real inventory actions and generated HTTP client", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });
  it("loads through actual typed transport and preserves generation", async () => {
    const requests: Request[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn((request: Request) => {
        requests.push(request);
        return Promise.resolve(
          response({ items: [DEVICE], total: "1", next_cursor: "opaque" }),
        );
      }),
    );
    const store = useDeviceInventory();
    const loading = store.load();
    expect(store.status).toBe("loading");
    await loading;
    expect(store.status).toBe("ready");
    expect(store.devices[0]?.generation).toBe("18446744073709551615");
    expect(
      new URL(requests[0]?.url ?? "http://invalid").searchParams.get("limit"),
    ).toBe("20");
    expect(requests[0]?.credentials).toBe("same-origin");
  });
  it("clears cached authorization state on401 and exposes request correlation", async () => {
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValueOnce(
          response({ items: [DEVICE], total: "1", next_cursor: "cursor" }),
        )
        .mockResolvedValueOnce(
          response(
            { code: "UNAUTHENTICATED", request_id: "test-request" },
            401,
          ),
        ),
    );
    const store = useDeviceInventory();
    await store.load();
    await store.load();
    expect(store.status).toBe("unauthorized");
    expect(store.devices).toEqual([]);
    expect(store.nextCursor).toBeNull();
    expect(store.requestId).toBe("test-request");
  });
  it("does not restore a late response after account clear", async () => {
    let finish: ((value: Response) => void) | undefined;
    vi.stubGlobal(
      "fetch",
      vi.fn(
        () =>
          new Promise<Response>((resolve) => {
            finish = resolve;
          }),
      ),
    );
    const store = useDeviceInventory();
    const pending = store.load();
    await vi.waitFor(() => {
      expect(finish).toBeTypeOf("function");
    });
    store.clear();
    finish?.(response({ items: [DEVICE], total: "1", next_cursor: null }));
    await pending;
    expect(store.status).toBe("idle");
    expect(store.devices).toEqual([]);
  });
  it("follows a newly paired device until it is online without clearing other cards", async () => {
    const second = {
      ...DEVICE,
      device_uuid: "00000000-0000-4000-8000-000000000002",
    };
    const offline = {
      ...DEVICE,
      connectivity: "offline",
      connection_generation: null,
    };
    const requests = vi
      .fn()
      .mockResolvedValueOnce(
        response({
          items: [offline, second],
          total: "2",
          next_cursor: "cursor",
        }),
      )
      .mockResolvedValueOnce(response(offline))
      .mockResolvedValueOnce(response(DEVICE));
    vi.stubGlobal("fetch", requests);
    const store = useDeviceInventory();
    await store.followPairing(DEVICE.device_uuid);
    expect(store.status).toBe("ready");
    expect(store.devices).toHaveLength(2);
    expect(store.devices[0]?.online).toBe(true);
    expect(store.nextCursor).toBe("cursor");
    expect(requests).toHaveBeenCalledTimes(3);
    expect(
      new URL(
        (requests.mock.calls[1]?.[0] as Request | undefined)?.url ??
          "https://invalid.invalid",
      ).pathname,
    ).toBe(`/api/v1/devices/${DEVICE.device_uuid}`);
  });
  it("does not restore a paired device after its account inventory is cleared", async () => {
    let finish: ((value: Response) => void) | undefined;
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValueOnce(
          response({ items: [], total: "0", next_cursor: null }),
        )
        .mockImplementationOnce(
          () =>
            new Promise<Response>((resolve) => {
              finish = resolve;
            }),
        ),
    );
    const store = useDeviceInventory();
    const pending = store.followPairing(DEVICE.device_uuid);
    await vi.waitFor(() => expect(finish).toBeTypeOf("function"));
    store.clear();
    finish?.(response(DEVICE));
    await pending;
    expect(store.status).toBe("idle");
    expect(store.devices).toEqual([]);
  });
  it("shows network failures and invalid200 separately", async () => {
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockRejectedValueOnce(new Error("offline"))
        .mockResolvedValueOnce(
          response({
            total: "1",
            items: [{ ...DEVICE, connection_generation: 123 }],
            next_cursor: null,
          }),
        ),
    );
    const store = useDeviceInventory();
    await store.load();
    expect(store.status).toBe("unavailable");
    await store.load();
    expect(store.status).toBe("error");
    expect(store.devices).toEqual([]);
  });
});
