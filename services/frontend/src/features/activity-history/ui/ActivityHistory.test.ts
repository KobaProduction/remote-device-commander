import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import ActivityHistory from "./ActivityHistory.vue";

function response(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

describe("account activity", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("requests and displays only bounded account history on demand", async () => {
    const fetcher = vi.fn().mockResolvedValue(
      response({
        items: [
          {
            id: "00000000-0000-4000-8000-000000000001",
            recorded_at: "2026-12-05T00:00:00.000Z",
            device_uuid: null,
            kind: "mcp.start_process",
            outcome: "ok",
            duration_ms: "23",
          },
        ],
      }),
    );
    vi.stubGlobal("fetch", fetcher);
    const wrapper = mount(ActivityHistory);
    expect(fetcher).not.toHaveBeenCalled();
    await wrapper.get("button").trigger("click");
    await flushPromises();
    expect(
      new URL(
        (fetcher.mock.calls[0]?.[0] as Request | undefined)?.url ??
          "https://invalid.invalid",
      ).pathname,
    ).toBe("/api/v1/activity");
    expect(wrapper.text()).toContain("start process");
    expect(wrapper.text()).toContain("23 ms");
    await wrapper.get("button").trigger("click");
    expect(wrapper.find("table").exists()).toBe(false);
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
    await wrapper.get("button").trigger("click");
    await flushPromises();
    expect(wrapper.get('[role="alert"]').text()).toContain("unavailable");
    expect(wrapper.find("table").exists()).toBe(false);
    await wrapper.findAll("button")[1]?.trigger("click");
    await flushPromises();
    expect(wrapper.get('[role="alert"]').text()).toContain("Sign in again");
    wrapper.unmount();
  });
});
