import { defineStore } from "pinia";
import { ref } from "vue";
import {
  type DeviceResult,
  fetchDevice,
  fetchInventory,
} from "../api/inventory.ts";
import type { Device } from "./device.ts";

export const useDeviceInventory = defineStore("rdc.device-inventory", () => {
  const devices = ref<Device[]>([]);
  const status = ref<
    "idle" | "loading" | "ready" | "unauthorized" | "unavailable" | "error"
  >("idle");
  const message = ref("");
  const requestId = ref<string | null>(null);
  const nextCursor = ref<string | null>(null);
  let requestVersion = 0;
  let activeRequest: AbortController | null = null;
  async function load(cursor: string | null = null): Promise<void> {
    const version = ++requestVersion;
    activeRequest?.abort();
    const controller = new AbortController();
    activeRequest = controller;
    if (cursor === null) {
      devices.value = [];
      nextCursor.value = null;
    }
    status.value = "loading";
    message.value = "";
    requestId.value = null;
    const result = await fetchInventory(cursor, controller.signal);
    if (version !== requestVersion) {
      return;
    }
    activeRequest = null;
    if (result.kind === "ready") {
      const combined =
        cursor === null ? result.items : [...devices.value, ...result.items];
      devices.value = [
        ...new Map(combined.map((device) => [device.id, device])).values(),
      ];
      nextCursor.value = result.nextCursor;
      status.value = "ready";
      return;
    }
    devices.value = [];
    nextCursor.value = null;
    status.value = result.kind;
    message.value = result.message;
    requestId.value = result.requestId;
  }
  function applyPairingResult(id: string, result: DeviceResult): boolean {
    if (result.kind === "unauthorized") {
      clear();
      status.value = "unauthorized";
      message.value = result.message;
      requestId.value = result.requestId;
      return false;
    }
    if (result.kind === "missing") {
      devices.value = devices.value.filter((device) => device.id !== id);
      return false;
    }
    if (result.kind !== "ready") {
      return false;
    }
    devices.value = [
      ...new Map(
        [...devices.value, result.device].map((device) => [device.id, device]),
      ).values(),
    ];
    return !result.device.online && result.device.approval === "approved";
  }

  async function trackPaired(
    id: string,
    version: number,
    signal: AbortSignal,
  ): Promise<void> {
    for (let attempt = 0; attempt < 15; attempt += 1) {
      if (
        signal.aborted ||
        devices.value.some((device) => device.id === id && device.online)
      ) {
        return;
      }
      const result = await fetchDevice(id, signal);
      if (signal.aborted || version !== requestVersion) {
        return;
      }
      if (!applyPairingResult(id, result)) {
        return;
      }
      await new Promise<void>((resolve) => setTimeout(resolve, 1000));
    }
  }

  async function followPairing(id: string): Promise<void> {
    const initial = load();
    const version = requestVersion;
    await initial;
    if (version !== requestVersion || status.value !== "ready") {
      return;
    }
    const controller = new AbortController();
    activeRequest = controller;
    const signal = AbortSignal.any([
      controller.signal,
      AbortSignal.timeout(15000),
    ]);
    try {
      await trackPaired(id, version, signal);
    } finally {
      if (activeRequest === controller) {
        activeRequest = null;
      }
    }
  }

  function clear(): void {
    ++requestVersion;
    activeRequest?.abort();
    activeRequest = null;
    devices.value = [];
    nextCursor.value = null;
    requestId.value = null;
    message.value = "";
    status.value = "idle";
  }
  return {
    devices,
    status,
    message,
    requestId,
    nextCursor,
    load,
    followPairing,
    clear,
  };
});
