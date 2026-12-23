import { describe, expect, it } from "vitest";
import { type DeviceTransport, mapDevice } from "./mapper.ts";

const device: DeviceTransport = {
  device_uuid: "00000000-0000-4000-8000-000000000001",
  label: "Workstation",
  alias: null,
  client_version: null,
  release_channel: null,
  platform: { os: "windows", architecture: "x86_64" },
  enrollment_status: "approved",
  connectivity: "online",
  control_enabled: true,
  last_seen_at: "2026-11-11T00:00:00.000Z",
  connection_generation: "18446744073709551615",
  capabilities: { terminal: true, files: true, http_proxy: false },
};
describe("inventory transport to UI boundary", () => {
  it("keeps uint64 generation lossless and maps domain-owned presentation", () => {
    const result = mapDevice(device);
    expect(result.generation).toBe("18446744073709551615");
    expect(result.platform).toBe("Windows · x86_64");
    expect(result.capabilities.proxy).toBe(false);
  });
  it("preserves explicit installed version and channel", () => {
    const result = mapDevice({
      ...device,
      client_version: "0.1.39",
      release_channel: "stable",
    });
    expect(result.clientVersion).toBe("0.1.39");
    expect(result.releaseChannel).toBe("stable");
  });
  it("keeps a blocked device online without exposing capabilities", () => {
    const result = mapDevice({ ...device, control_enabled: false });
    expect(result.online).toBe(true);
    expect(result.controlEnabled).toBe(false);
    expect(result.generation).toBe(device.connection_generation);
    expect(Object.values(result.capabilities)).not.toContain(true);
  });
  it("fences stale offline or unapproved capabilities", () => {
    expect(
      mapDevice({ ...device, connectivity: "offline" }).capabilities,
    ).toEqual({ terminal: false, files: false, proxy: false });
    expect(mapDevice({ ...device, enrollment_status: "revoked" }).online).toBe(
      false,
    );
  });
  it("masks a suspended device's stale online projection", () => {
    const result = mapDevice({ ...device, enrollment_status: "suspended" });
    expect(result.approval).toBe("suspended");
    expect(result.online).toBe(false);
    expect(result.generation).toBeNull();
    expect(result.capabilities).toEqual({
      terminal: false,
      files: false,
      proxy: false,
    });
  });
  it("rejects malformed or independently versioned remote responses", () => {
    for (const invalid of [
      null,
      {},
      { ...device, device_uuid: "bad" },
      { ...device, connection_generation: 9_007_199_254_740_992 },
      { ...device, last_seen_at: "yesterday" },
      { ...device, capabilities: null },
      { ...device, connectivity: "perhaps" },
    ]) {
      expect(() => mapDevice(invalid)).toThrow("Invalid device response");
    }
  });
});
