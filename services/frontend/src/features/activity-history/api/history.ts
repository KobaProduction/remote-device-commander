import { type components, createManagementClient } from "@/shared/api/index.ts";

export type ActivityEntry = components["schemas"]["ActivityEntry"];
export type ActivityResult =
  | { kind: "ready"; items: ActivityEntry[] }
  | { kind: "unauthorized" | "unavailable" };

const kinds = new Set([
  "device.approved",
  "device.resumed",
  "device.suspended",
  "device.revoked",
  "device.rejected",
  "device.pending",
  "access.granted",
  "access.revoked",
  "access.relinked",
  "access.unlinked",
  "mcp.list_devices",
  "mcp.start_process",
  "mcp.read_process_output",
  "mcp.interact_with_process",
  "mcp.list_sessions",
  "mcp.download_file",
  "mcp.upload_file",
  "mcp.proxy_open",
  "mcp.proxy_request",
  "mcp.proxy_close",
  "mcp.force_terminate",
]);
const uuid = /^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/iu;
const decimal = /^\d{1,20}$/u;
function validRecord(entry: ActivityEntry): boolean {
  const operation = kinds.has(entry.kind) && entry.kind.startsWith("mcp.");
  if (
    !kinds.has(entry.kind) ||
    !uuid.test(entry.id) ||
    !Number.isFinite(Date.parse(entry.recorded_at))
  ) {
    return false;
  }
  if (
    entry.device_uuid !== null &&
    entry.device_uuid !== undefined &&
    !uuid.test(entry.device_uuid)
  ) {
    return false;
  }
  return operation
    ? (entry.outcome === "ok" || entry.outcome === "error") &&
        typeof entry.duration_ms === "string" &&
        decimal.test(entry.duration_ms)
    : (entry.outcome === null || entry.outcome === undefined) &&
        (entry.duration_ms === null || entry.duration_ms === undefined);
}

export async function fetchActivity(
  signal: AbortSignal,
): Promise<ActivityResult> {
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.GET("/api/v1/activity", {
      cache: "no-store",
      signal,
    });
    if (result.response.status === 401) {
      return { kind: "unauthorized" };
    }
    const items = result.data?.items;
    if (
      !result.response.ok ||
      !Array.isArray(items) ||
      items.length > 100 ||
      !items.every(validRecord)
    ) {
      return { kind: "unavailable" };
    }
    return { kind: "ready", items };
  } catch {
    return { kind: "unavailable" };
  }
}
