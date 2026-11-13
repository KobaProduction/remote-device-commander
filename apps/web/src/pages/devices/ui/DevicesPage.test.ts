import { flushPromises, mount } from "@vue/test-utils";
import { createPinia } from "pinia";
import { afterEach, describe, expect, it, vi } from "vitest";
import { nextTick } from "vue";
import DevicesPage from "./DevicesPage.vue";

function reply(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}
describe("inventory route states through real store and transport", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });
  it("shows loading then actual authentication denial without a token form", async () => {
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
    const page = mount(DevicesPage, { global: { plugins: [createPinia()] } });
    await nextTick();
    expect(page.get('[role="status"]').text()).toContain("Loading");
    await vi.waitFor(() => {
      expect(finish).toBeTypeOf("function");
    });
    finish?.(
      reply({ code: "UNAUTHENTICATED", request_id: "request-401" }, 401),
    );
    await flushPromises();
    expect(page.get('[role="alert"]').text()).toContain(
      "Authentication required",
    );
    expect(page.text()).toContain("request-401");
    expect(page.find('input[type="password"]').exists()).toBe(false);
    expect(page.find("article").exists()).toBe(false);
    page.unmount();
  });
  it("shows a real authorized empty result and retries network errors", async () => {
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockRejectedValueOnce(new Error("offline"))
        .mockResolvedValueOnce(reply({ items: [], next_cursor: null })),
    );
    const page = mount(DevicesPage, { global: { plugins: [createPinia()] } });
    await flushPromises();
    expect(page.get('[role="alert"]').text()).toContain("Unable to contact");
    await page.get("button").trigger("click");
    await flushPromises();
    expect(page.get('[role="status"]').text()).toContain(
      "No devices available",
    );
    page.unmount();
  });
});
