import { defineStore } from "pinia";
import { ref } from "vue";
import { fetchInventory } from "../api/inventory.ts";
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
  return { devices, status, message, requestId, nextCursor, load, clear };
});
