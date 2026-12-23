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
  <div class="flex min-w-0 flex-col gap-1">
    <Button type="button" size="sm" variant="outline" class="w-full min-w-0 px-1.5 text-xs" :disabled="pending" :aria-busy="pending" :aria-label="`${enabled ? 'Disable' : 'Enable'} agent control for ${label}`" @click="toggle">
      <span v-if="pending" aria-hidden="true" class="size-4 rounded-full border-2 border-current border-r-transparent motion-safe:animate-spin" />
      {{ pending ? "Updating…" : enabled ? "Disable control" : "Enable control" }}
    </Button>
    <span v-if="failed" role="alert" class="text-xs text-destructive">Update failed. Refresh to verify.</span>
  </div>
</template>
