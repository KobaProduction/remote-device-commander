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
  const total = ref("0");
  const pageSize = ref(20);
  const pageCursors = ref<(string | null)[]>([null]);
  const page = ref(1);
  let requestVersion = 0;
  let activeRequest: AbortController | null = null;
  async function load(cursor: string | null = null): Promise<void> {
    const version = ++requestVersion;
    activeRequest?.abort();
    const controller = new AbortController();
    activeRequest = controller;
    devices.value = [];
    nextCursor.value = null;
    status.value = "loading";
    message.value = "";
    requestId.value = null;
    const result = await fetchInventory(
      cursor,
      controller.signal,
      pageSize.value,
    );
    if (version !== requestVersion) {
      return;
    }
    activeRequest = null;
    if (result.kind === "ready") {
      devices.value = result.items;
      total.value = result.total;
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
  async function first(): Promise<void> {
    pageCursors.value = [null];
    page.value = 1;
    await load();
  }
  async function next(): Promise<void> {
    if (!nextCursor.value || status.value !== "ready") {
      return;
    }
    const cursor = nextCursor.value;
    pageCursors.value = [...pageCursors.value.slice(0, page.value), cursor];
    page.value += 1;
    await load(cursor);
  }
  async function previous(): Promise<void> {
    if (page.value <= 1 || status.value === "loading") {
      return;
    }
    page.value -= 1;
    await load(pageCursors.value[page.value - 1] ?? null);
  }
  async function resize(size: number): Promise<void> {
    pageSize.value = size;
    await first();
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
    const initial = first();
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

  function setLabel(id: string, label: string): void {
    const device = devices.value.find((item) => item.id === id);
    if (device) {
      device.label = label;
    }
  }

  function setControl(id: string, enabled: boolean): void {
    const device = devices.value.find((item) => item.id === id);
    if (device) {
      device.controlEnabled = enabled;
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
    total.value = "0";
    page.value = 1;
    pageCursors.value = [null];
    status.value = "idle";
  }
  return {
    devices,
    status,
    message,
    requestId,
    nextCursor,
    total,
    page,
    pageSize,
    first,
    next,
    previous,
    resize,
    load,
    setControl,
    setLabel,
    followPairing,
    clear,
  };
});
