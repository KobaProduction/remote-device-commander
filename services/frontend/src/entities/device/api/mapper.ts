import type { components } from "@/shared/api/index.ts";
import type { Device } from "../model/device.ts";

export type DeviceTransport = components["schemas"]["DeviceSummary"];

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/iu;
const DECIMAL = /^(?:0|[1-9][0-9]{0,19})$/u;
const UTC_TIME = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z$/u;
const APPROVALS = new Set<unknown>([
  "pending",
  "approved",
  "suspended",
  "rejected",
  "revoked",
]);
const OPERATING_SYSTEMS = new Set<unknown>(["windows", "linux", "unknown"]);
const OS_LABELS: Record<DeviceTransport["platform"]["os"], string> = {
  windows: "Windows",
  linux: "Linux",
  unknown: "Unknown",
};

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
function isGeneration(value: unknown): boolean {
  return (
    value === null ||
    (typeof value === "string" &&
      DECIMAL.test(value) &&
      BigInt(value) <= 18446744073709551615n)
  );
}
function isTimestamp(value: unknown): boolean {
  return (
    value === null ||
    (typeof value === "string" &&
      UTC_TIME.test(value) &&
      Number.isFinite(Date.parse(value)))
  );
}
function isPlatform(value: unknown): boolean {
  return (
    isObject(value) &&
    OPERATING_SYSTEMS.has(value.os) &&
    typeof value.architecture === "string"
  );
}
function isCapabilities(value: unknown): boolean {
  return (
    isObject(value) &&
    typeof value.terminal === "boolean" &&
    typeof value.files === "boolean" &&
    typeof value.http_proxy === "boolean"
  );
}
function isSummary(value: unknown): value is DeviceTransport {
  if (!isObject(value)) {
    return false;
  }
  return (
    typeof value.device_uuid === "string" &&
    UUID.test(value.device_uuid) &&
    value.device_uuid !== "00000000-0000-0000-0000-000000000000" &&
    typeof value.label === "string" &&
    (value.alias === null || typeof value.alias === "string") &&
    (value.client_version === null ||
      typeof value.client_version === "string") &&
    (value.release_channel === null ||
      value.release_channel === "stable" ||
      value.release_channel === "nightly") &&
    APPROVALS.has(value.enrollment_status) &&
    typeof value.control_enabled === "boolean" &&
    (value.connectivity === "online" || value.connectivity === "offline") &&
    isPlatform(value.platform) &&
    isCapabilities(value.capabilities) &&
    isTimestamp(value.last_seen_at) &&
    isGeneration(value.connection_generation)
  );
}

export function mapDevice(value: unknown): Device {
  if (!isSummary(value)) {
    throw new Error("Invalid device response");
  }
  const online =
    value.connectivity === "online" && value.enrollment_status === "approved";
  return {
    id: value.device_uuid,
    label: value.label,
    clientVersion: value.client_version,
    releaseChannel: value.release_channel,
    platform: `${OS_LABELS[value.platform.os]} · ${value.platform.architecture}`,
    approval: value.enrollment_status,
    online,
    controlEnabled: value.control_enabled,
    lastSeen: value.last_seen_at,
    generation: online ? value.connection_generation : null,
    capabilities: {
      terminal: online && value.control_enabled && value.capabilities.terminal,
      files: online && value.control_enabled && value.capabilities.files,
      proxy: online && value.control_enabled && value.capabilities.http_proxy,
    },
  };
}
