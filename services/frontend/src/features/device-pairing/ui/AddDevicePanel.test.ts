import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import AddDevicePanel from "./AddDevicePanel.vue";

describe("connection command", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("looks up the entered code without confirming or putting the secret in a URL", async () => {
    const pairingId = "11111111-2222-4333-8444-555555555555";
    const requests: Request[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn((request: Request) => {
        requests.push(request);
        return new Response(JSON.stringify({ pairing_uuid: pairingId }), {
          headers: { "Content-Type": "application/json" },
        });
      }),
    );
    const panel = mount(AddDevicePanel, {
      props: { csrfToken: "fixture-csrf" },
    });
    await panel.get("#manual-pairing-code").setValue("a1b2c3d4e5");
    await panel.get("form").trigger("submit");
    await flushPromises();
    expect(requests).toHaveLength(1);
    expect(requests[0]?.url).toContain("/api/v1/pairings/lookup");
    expect(requests[0]?.url).not.toContain("A1B2C3D4E5");
    expect(requests[0]?.headers.get("x-rdc-csrf")).toBe("fixture-csrf");
    expect(await requests[0]?.json()).toEqual({
      verification_code: "A1B2C3D4E5",
    });
    expect(panel.emitted("located")).toEqual([[pairingId, "A1B2C3D4E5"]]);
    panel.unmount();
  });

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
    expect(panel.text()).toContain("remote-device-commander start");
    expect(panel.text()).toContain("remote-device-commander status");
    expect(panel.text()).toContain("remote-device-commander stop");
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
    expect(panel.text()).toContain("remote-device-commander start");
    expect(panel.text()).toContain("remote-device-commander status");
    expect(panel.text()).toContain("remote-device-commander stop");
    expect(panel.get("code").text()).toContain("raw.githubusercontent.com");
    await panel.get("select#rdc-launcher-source").setValue("hosted");
    expect(panel.get("code").text()).toContain(
      `"${globalThis.location.origin}/scripts/connect.sh"`,
    );
    expect(panel.get("code").text()).toContain("--nightly --install");
    panel.unmount();
  });
});
