<script setup lang="ts">
import { onMounted, ref } from "vue";
import { createManagementClient } from "@/shared/api/index.ts";
import { Button } from "@/shared/ui/button/index.ts";

const props = defineProps<{ deviceId: string; csrfToken: string }>();
const current = ref<number | null>(null);
const selected = ref(4);
const busy = ref(false);
const hasError = ref(false);
const saved = ref(false);
const choices = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];

onMounted(async () => {
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.GET("/api/v1/devices/{device_uuid}/terminal-limit", {
      params: { path: { device_uuid: props.deviceId } },
    });
    const limit = result.data?.terminal_limit;
    if (result.response.ok && typeof limit === "number" && Number.isInteger(limit) && limit >= 1 && limit <= 10) {
      current.value = limit;
      selected.value = limit;
    } else {
      hasError.value = true;
    }
  } catch {
    hasError.value = true;
  }
});

async function save(): Promise<void> {
  if (busy.value || current.value === null || selected.value === current.value) {
    return;
  }
  busy.value = true;
  hasError.value = false;
  saved.value = false;
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.PUT("/api/v1/devices/{device_uuid}/terminal-limit", {
      params: {
        path: { device_uuid: props.deviceId },
        header: { "x-rdc-csrf": props.csrfToken },
      },
      body: { terminal_limit: selected.value },
    });
    if (result.response.status === 204) {
      current.value = selected.value;
      saved.value = true;
    } else {
      hasError.value = true;
    }
  } catch {
    hasError.value = true;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="my-3 flex flex-wrap items-center justify-between gap-2 border-b pb-3">
    <div class="min-w-0 text-sm">
      <label :for="`terminal-limit-${deviceId}`" class="font-semibold">Terminal slots</label>
      <p class="muted text-xs">Per-device limit (1–10, default 4). Applies on reconnect; older clients may support fewer slots.</p>
      <p v-if="hasError" role="alert" class="text-xs text-destructive">Unable to load or save terminal limit.</p>
      <p v-else-if="saved" role="status" class="muted text-xs">Saved. Reconnect the client to apply.</p>
    </div>
    <div class="flex items-center gap-2">
      <select :id="`terminal-limit-${deviceId}`" v-model.number="selected" class="rounded-md border bg-background px-2 py-1 text-sm" :disabled="busy || current === null">
        <option v-for="limit in choices" :key="limit" :value="limit">{{ limit }}</option>
      </select>
      <Button type="button" size="sm" variant="outline" :disabled="busy || current === null || current === selected" @click="save">Save</Button>
    </div>
  </div>
</template>
