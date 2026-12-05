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
      vi.fn((input: RequestInfo | URL) =>
        String(input).endsWith("/auth/me")
          ? Promise.resolve(reply(null, 401))
          : new Promise<Response>((resolve) => {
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
    expect(page.get("#account-heading").text()).toContain(
      "Sign in to Remote Device Commander",
    );
    expect(
      page.findAll("button").some((button) => button.text() === "Sign in"),
    ).toBe(true);
    expect(page.get(".brand-mark").attributes("aria-hidden")).toBe("true");
    expect(page.get(".brand-mark").attributes("src")).toBe("/logo.svg");
    expect(page.get(".brand-mark").attributes("alt")).toBe("");
    expect(page.text()).not.toContain("request-401");
    expect(page.find('input[type="password"]').exists()).toBe(false);
    expect(page.find("article").exists()).toBe(false);
    page.unmount();
  });
  it("shows a callback failure inside the console with a sign-in retry", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockImplementation(() => Promise.resolve(reply(null, 401))),
    );
    const page = mount(DevicesPage, {
      props: { loginError: "unavailable" },
      global: { plugins: [createPinia()] },
    });
    await flushPromises();
    expect(page.get('[role="alert"]').text()).toContain(
      "Sign-in could not be completed",
    );
    expect(page.get('[role="alert"]').text()).toContain("identity service");
    expect(
      page.findAll("button").some((button) => button.text() === "Try again"),
    ).toBe(true);
    expect(page.text()).not.toContain("Authentication unavailable");
    page.unmount();
  });
  it("shows a real authorized empty result and retries network errors", async () => {
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockRejectedValueOnce(new Error("offline"))
        .mockResolvedValueOnce(
          reply({ items: [], total: "0", next_cursor: null }),
        ),
    );
    const page = mount(DevicesPage, { global: { plugins: [createPinia()] } });
    await flushPromises();
    expect(page.get('[role="alert"]').text()).toContain("Unable to contact");
    await page.get("button").trigger("click");
    await flushPromises();
    expect(page.text()).toContain("No devices available");
    page.unmount();
  });
});
