import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import ActivityHistory from "./ActivityHistory.vue";

const DEVICE = "00000000-0000-4000-8000-000000000001";
const ENTRY = {
  id: "00000000-0000-4000-8000-000000000002",
  recorded_at: "2026-12-05T00:00:00.000Z",
  device_uuid: DEVICE,
  kind: "mcp.start_process",
  outcome: "ok",
  duration_ms: "23",
};
function response(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}
function ready(kind: string, next: string | null): Response {
  return response({
    items: [{ ...ENTRY, kind }],
    total: "21",
    next_cursor: next,
  });
}

describe("account activity", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("requests device-filtered pages and restores the previous cursor", async () => {
    const fetcher = vi
      .fn()
      .mockResolvedValueOnce(ready("mcp.start_process", "cursor"))
      .mockResolvedValueOnce(ready("mcp.list_sessions", null))
      .mockResolvedValueOnce(ready("mcp.start_process", "cursor"));
    vi.stubGlobal("fetch", fetcher);
    const wrapper = mount(ActivityHistory, {
      props: { deviceId: DEVICE, deviceLabel: "Test device" },
    });
    await flushPromises();
    expect(wrapper.text()).toContain("Test device activity");
    expect(wrapper.text()).toContain("start process");
    expect(wrapper.text()).toContain("23 ms");
    expect(wrapper.get("time").text()).not.toBe(ENTRY.recorded_at);
    const request = fetcher.mock.calls[0]?.[0] as Request;
    expect(new URL(request.url).searchParams.get("device_uuid")).toBe(DEVICE);
    expect(new URL(request.url).searchParams.get("limit")).toBe("20");
    await wrapper
      .findAll("button")
      .find((button) => button.text() === "Next")
      ?.trigger("click");
    await flushPromises();
    expect(wrapper.text()).toContain("Page 2 of 2");
    expect(wrapper.text()).toContain("list sessions");
    const nextRequest: unknown = fetcher.mock.calls[1]?.[0];
    expect(nextRequest).toBeInstanceOf(Request);
    if (!(nextRequest instanceof Request)) {
      throw new Error("Missing next request");
    }
    expect(new URL(nextRequest.url).searchParams.get("cursor")).toBe("cursor");
    await wrapper
      .findAll("button")
      .find((button) => button.text() === "Previous")
      ?.trigger("click");
    await flushPromises();
    expect(wrapper.text()).toContain("Page 1 of 2");
    const previousRequest: unknown = fetcher.mock.calls[2]?.[0];
    expect(previousRequest).toBeInstanceOf(Request);
    if (!(previousRequest instanceof Request)) {
      throw new Error("Missing previous request");
    }
    expect(new URL(previousRequest.url).searchParams.has("cursor")).toBe(false);
    wrapper.unmount();
  });

  it("does not display malformed or unauthorized activity", async () => {
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValueOnce(response({ items: [null] }))
        .mockResolvedValueOnce(response({}, 401)),
    );
    const wrapper = mount(ActivityHistory);
    await flushPromises();
    expect(wrapper.get('[role="alert"]').text()).toContain(
      "Unable to load activity",
    );
    expect(wrapper.find("table").exists()).toBe(false);
    await wrapper.get("button").trigger("click");
    await flushPromises();
    expect(wrapper.get('[role="alert"]').text()).toContain("Sign in again");
    wrapper.unmount();
  });
});
