import { flushPromises, mount } from "@vue/test-utils";
import { createPinia } from "pinia";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useBrowserAccount } from "../model/session.ts";
import AccountMenu from "./AccountMenu.vue";

const csrfToken = "C".repeat(43);

function fixture(status: number) {
  const pinia = createPinia();
  const account = useBrowserAccount(pinia);
  account.state = {
    kind: "authenticated",
    displayName: "Operator",
    csrfToken,
  };
  const fetcher = vi.fn().mockResolvedValue(new Response(null, { status }));
  const replace = vi.fn();
  vi.stubGlobal("fetch", fetcher);
  vi.stubGlobal("location", { replace });
  const wrapper = mount(AccountMenu, { global: { plugins: [pinia] } });
  async function click(name: string): Promise<void> {
    const button = wrapper
      .findAll("button")
      .find((item) => item.text() === name);
    if (!button) {
      throw new Error(`Missing account action: ${name}`);
    }
    await button.trigger("click");
    await flushPromises();
  }
  return { account, click, fetcher, replace, wrapper };
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("account navigation", () => {
  it("revokes the local session before starting account selection", async () => {
    const { account, click, fetcher, replace, wrapper } = fixture(204);
    await click("Switch account");
    expect(fetcher).toHaveBeenCalledWith(
      "/auth/logout",
      expect.objectContaining({
        method: "POST",
        headers: { "x-rdc-csrf": csrfToken },
      }),
    );
    expect(account.state).toEqual({ kind: "unauthenticated" });
    expect(replace).toHaveBeenCalledExactlyOnceWith("/auth/login");
    wrapper.unmount();
  });

  it("does not start a new login when session revocation fails", async () => {
    const { account, click, replace, wrapper } = fixture(503);
    await click("Switch account");
    expect(account.state.kind).toBe("authenticated");
    expect(replace).not.toHaveBeenCalled();
    expect(wrapper.get('[role="alert"]').text()).toContain("Try again");
    expect(account.busy).toBe(false);
    wrapper.unmount();
  });

  it("signs out locally without starting another login", async () => {
    const { account, click, replace, wrapper } = fixture(204);
    await click("Sign out");
    expect(account.state).toEqual({ kind: "unauthenticated" });
    expect(replace).toHaveBeenCalledExactlyOnceWith("/");
    wrapper.unmount();
  });
});
