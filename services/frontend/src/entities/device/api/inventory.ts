import { createManagementClient } from "@/shared/api/index.ts";
import type { Device } from "../model/device.ts";
import { mapDevice } from "./mapper.ts";

export type InventoryResult =
  | { kind: "ready"; items: Device[]; nextCursor: string | null; total: string }
  | {
      kind: "unauthorized" | "unavailable" | "error";
      message: string;
      requestId: string | null;
    };

function requestId(value: unknown): string | null {
  if (typeof value !== "object" || value === null || !("request_id" in value)) {
    return null;
  }
  return typeof value.request_id === "string" && value.request_id.length <= 64
    ? value.request_id
    : null;
}
const totalPattern = /^\d{1,20}$/u;
type InventoryFailure = Exclude<InventoryResult, { kind: "ready" }>;

function failure(status: number, error: unknown): InventoryFailure {
  if (status === 401) {
    return {
      kind: "unauthorized",
      message:
        "Authentication required. Sign in through the configured server.",
      requestId: requestId(error),
    };
  }
  return {
    kind: status >= 500 ? "unavailable" : "error",
    message: "The server could not load your inventory.",
    requestId: requestId(error),
  };
}
function parsePage(value: unknown): InventoryResult {
  try {
    if (
      typeof value !== "object" ||
      value === null ||
      !("items" in value) ||
      !Array.isArray(value.items) ||
      !("next_cursor" in value) ||
      !(value.next_cursor === null || typeof value.next_cursor === "string") ||
      !("total" in value) ||
      typeof value.total !== "string" ||
      !totalPattern.test(value.total) ||
      value.items.length > 100
    ) {
      throw new Error("Invalid inventory response");
    }
    return {
      kind: "ready",
      items: value.items.map(mapDevice),
      nextCursor: value.next_cursor,
      total: value.total,
    };
  } catch {
    return {
      kind: "error",
      message: "The server returned an invalid inventory response.",
      requestId: null,
    };
  }
}
export async function fetchInventory(
  cursor: string | null = null,
  signal?: AbortSignal,
  limit = 20,
): Promise<InventoryResult> {
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.GET("/api/v1/devices", {
      params: { query: { limit, ...(cursor === null ? {} : { cursor }) } },
      ...(signal ? { signal } : {}),
    });
    if (!result.response.ok) {
      return failure(result.response.status, result.error);
    }
    return parsePage(result.data);
  } catch {
    return {
      kind: "unavailable",
      message: "Unable to contact the server. Check the connection and retry.",
      requestId: null,
    };
  }
}

export type DeviceResult =
  | { kind: "ready"; device: Device }
  | { kind: "missing" }
  | InventoryFailure;

export async function fetchDevice(
  id: string,
  signal: AbortSignal,
): Promise<DeviceResult> {
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.GET("/api/v1/devices/{device_uuid}", {
      params: { path: { device_uuid: id } },
      cache: "no-store",
      signal,
    });
    if (result.response.status === 404) {
      return { kind: "missing" };
    }
    if (!result.response.ok) {
      return failure(result.response.status, result.error);
    }
    const device = mapDevice(result.data);
    if (device.id !== id) {
      throw new Error("Unexpected device identity");
    }
    return { kind: "ready", device };
  } catch {
    return {
      kind: "unavailable",
      message: "Unable to refresh the device.",
      requestId: null,
    };
  }
}
