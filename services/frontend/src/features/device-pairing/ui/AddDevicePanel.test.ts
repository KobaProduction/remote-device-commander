import { mount } from "@vue/test-utils";
import { describe, expect, it } from "vitest";
import AddDevicePanel from "./AddDevicePanel.vue";

describe("connection command", () => {
  it("defaults to stable portable and independently selects channel and mode", async () => {
    const panel = mount(AddDevicePanel);
    expect(panel.get("select#rdc-release-channel").element).toHaveProperty(
      "value",
      "stable",
    );
    expect(panel.get("select#rdc-connection-mode").element).toHaveProperty(
      "value",
      "portable",
    );
    expect(panel.get("code").text()).toContain("--progress-bar");
    expect(panel.get("code").text()).toContain("--connect-timeout 15");
    expect(panel.get("code").text()).not.toContain("--nightly");
    expect(panel.get("code").text()).not.toContain("--install");
    await panel.get("select#rdc-release-channel").setValue("nightly");
    expect(panel.get("code").text()).toContain("--nightly");
    expect(panel.get("code").text()).not.toContain("--install");
    await panel.get("select#rdc-connection-mode").setValue("install");
    expect(panel.get("code").text()).toContain("sudo sh -s --");
    expect(panel.get("code").text()).toContain("--nightly --install");
    await panel.get("select#rdc-release-channel").setValue("stable");
    expect(panel.get("code").text()).not.toContain("--nightly");
    expect(panel.get("code").text()).toContain("--install");
    panel.unmount();
  });

  it("can fetch the same launcher from GitHub without changing the target server or mode", async () => {
    const panel = mount(AddDevicePanel);
    expect(panel.get("select#rdc-launcher-source").element).toHaveProperty(
      "value",
      "hosted",
    );
    await panel.get("select#rdc-launcher-source").setValue("github");
    expect(panel.get("code").text()).toContain(
      "https://raw.githubusercontent.com/KobaProduction/remote-device-commander/main/services/frontend/public/scripts/connect.sh",
    );
    expect(panel.get("code").text()).toContain(
      `--server "${globalThis.location.origin}"`,
    );
    expect(panel.get("code").text()).not.toContain("--nightly");
    expect(panel.get("code").text()).not.toContain("--install");
    await panel.get("select#rdc-release-channel").setValue("nightly");
    await panel.get("select#rdc-connection-mode").setValue("install");
    expect(panel.get("code").text()).toContain("--nightly --install");
    expect(panel.get("code").text()).toContain("sudo sh -s --");
    expect(panel.get("code").text()).toContain("raw.githubusercontent.com");
    await panel.get("select#rdc-launcher-source").setValue("hosted");
    expect(panel.get("code").text()).toContain(
      `"${globalThis.location.origin}/scripts/connect.sh"`,
    );
    expect(panel.get("code").text()).toContain("--nightly --install");
    panel.unmount();
  });
});
