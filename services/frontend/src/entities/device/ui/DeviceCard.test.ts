import { mount } from "@vue/test-utils";
import { describe, expect, it } from "vitest";
import type { Device } from "../model/device.ts";
import DeviceCard from "./DeviceCard.vue";

const offline: Device = {
  id: "00000000-0000-4000-8000-000000000001",
  label: "Device with <script> in its label",
  platform: "Linux · aarch64",
  approval: "approved",
  online: false,
  controlEnabled: true,
  lastSeen: null,
  generation: null,
  capabilities: { terminal: false, files: false, proxy: false },
};
describe("neutral device presentation", () => {
  it("shows offline execution and default-off proxy without an enable toggle", () => {
    const card = mount(DeviceCard, { props: { device: offline } });
    expect(card.text()).toContain("Offline");
    expect(card.find("dialog").exists()).toBe(false);
    expect(card.find(".capabilities").exists()).toBe(false);
  });
  it("shows blocked control and connectivity independently", () => {
    const device = { ...offline, online: true, controlEnabled: false };
    const card = mount(DeviceCard, { props: { device } });
    expect(card.text()).toContain("Online");
    expect(card.find("dialog").exists()).toBe(false);
  });
  it("preserves long device names and shows version and release channel", () => {
    const device = {
      ...offline,
      label: "Office workstation – development and remote operations",
      clientVersion: "0.1.41",
      releaseChannel: "nightly",
    };
    const card = mount(DeviceCard, { props: { device } });
    expect(card.get("h2").text()).toBe(device.label);
    expect(card.get("h2").classes()).toContain("break-words");
    expect(card.text()).toContain("v0.1.41");
    expect(card.text()).toContain("nightly");
  });
  it("distinguishes suspended devices and missing version metadata", () => {
    const device: Device = {
      ...offline,
      approval: "suspended",
      clientVersion: null,
    };
    const card = mount(DeviceCard, { props: { device } });
    expect(card.text()).toContain("suspended");
    expect(card.text()).toContain("Version unknown");
  });
  it("escapes metadata and identifies the explicit stable device", () => {
    const card = mount(DeviceCard, { props: { device: offline } });
    expect(card.get("h2").text()).toBe(offline.label);
    expect(card.find("script").exists()).toBe(false);
    expect(card.find("button").text()).toBe("Details");
    expect(card.text()).not.toContain("Client version");
    expect(card.text()).not.toContain("Never observed");
  });
});
