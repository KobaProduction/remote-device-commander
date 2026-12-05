import { flushPromises, mount } from "@vue/test-utils";
import { describe, expect, it, vi } from "vitest";
import { unlinkAllDevices } from "../api/unlink.ts";
import UnlinkAllDevices from "./UnlinkAllDevices.vue";

vi.mock("../api/unlink.ts", () => ({
  unlinkAllDevices: vi.fn(),
}));

describe("UnlinkAllDevices", () => {
  it("requires confirmation, supports cancellation, and reports success", async () => {
    const unlink = vi.mocked(unlinkAllDevices);
    unlink.mockReset().mockResolvedValue(true);
    const wrapper = mount(UnlinkAllDevices, {
      props: { csrfToken: "fixture" },
    });
    await wrapper.get("button").trigger("click");
    expect(unlink).not.toHaveBeenCalled();
    await wrapper.get('[data-test="cancel-unlink-all"]').trigger("click");
    expect(unlink).not.toHaveBeenCalled();
    await wrapper.get("button").trigger("click");
    await wrapper.get('[data-test="confirm-unlink-all"]').trigger("click");
    await flushPromises();
    expect(unlink).toHaveBeenCalledExactlyOnceWith("fixture");
    expect(wrapper.emitted("removed")).toHaveLength(1);
    wrapper.unmount();
  });

  it("keeps the confirmation available on failure", async () => {
    const unlink = vi.mocked(unlinkAllDevices);
    unlink.mockReset().mockResolvedValue(false);
    const wrapper = mount(UnlinkAllDevices, {
      props: { csrfToken: "fixture" },
    });
    await wrapper.get("button").trigger("click");
    await wrapper.get('[data-test="confirm-unlink-all"]').trigger("click");
    await flushPromises();
    expect(wrapper.get('[role="alert"]').text()).toContain("Unable");
    expect(wrapper.emitted("removed")).toBeUndefined();
    expect(
      wrapper.get('[data-test="confirm-unlink-all"]').attributes("disabled"),
    ).toBeUndefined();
    wrapper.unmount();
  });
});
