<script setup lang="ts">
import { ref } from "vue";
import { createManagementClient } from "@/shared/api/index.ts";
import { Button } from "@/shared/ui/button/index.ts";

const props = defineProps<{ deviceId: string; enabled: boolean; csrfToken: string; label: string }>();
const emit = defineEmits<{ changed: [enabled: boolean] }>();
const pending = ref(false);
const failed = ref(false);

async function toggle() {
  if (pending.value) { return; }
  const enabled = !props.enabled;
  pending.value = true;
  failed.value = false;
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.PUT("/api/v1/devices/{device_uuid}/control", {
      params: {
        path: { device_uuid: props.deviceId },
        header: { "x-rdc-csrf": props.csrfToken },
      },
      body: { enabled },
    });
    if (result.response.status === 204) {
      emit("changed", enabled);
    } else {
      failed.value = true;
    }
  } catch {
    failed.value = true;
  } finally {
    pending.value = false;
  }
}
</script>

<template>
  <div class="my-3 flex items-center justify-between gap-2 border-y py-2">
    <div class="min-w-0 text-sm">
      <strong>Agent control</strong>
      <p v-if="failed" role="alert" class="text-xs font-medium">Refresh to verify</p>
      <p v-else role="status" aria-atomic="true" class="muted text-xs">
        <span class="sr-only">Agent control for {{ label }}: </span>
        {{ pending ? "Updating…" : enabled ? "Enabled" : "Disabled" }}
      </p>
    </div>
    <Button type="button" class="w-24 shrink-0" size="sm" variant="outline" :disabled="pending" :aria-busy="pending" @click="toggle">
      <span v-if="pending" aria-hidden="true" class="size-4 rounded-full border-2 border-current border-r-transparent motion-safe:animate-spin" />
      <span :class="{ 'sr-only': pending }">{{ enabled ? "Disable" : "Enable" }}</span>
      <span class="sr-only"> agent control for {{ label }}</span>
    </Button>
  </div>
</template>
