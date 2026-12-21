<script setup lang="ts">
import { ref } from "vue";
import { createManagementClient } from "@/shared/api/index.ts";
import { Button } from "@/shared/ui/button/index.ts";

const props = defineProps<{ deviceId: string; enabled: boolean; csrfToken: string; label: string }>();
const emit = defineEmits<{ changed: [] }>();
const pending = ref(false);
const failed = ref(false);

async function toggle() {
  if (pending.value) { return; }
  pending.value = true;
  failed.value = false;
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.PUT("/api/v1/devices/{device_uuid}/control", {
      params: {
        path: { device_uuid: props.deviceId },
        header: { "x-rdc-csrf": props.csrfToken },
      },
      body: { enabled: !props.enabled },
    });
    if (result.response.status === 204) {
      emit("changed");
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
  <Button type="button" size="sm" variant="outline" :disabled="pending" @click="toggle">
    {{ pending ? "Saving…" : enabled ? "Disable agent control" : "Enable agent control" }}
    <span class="sr-only"> for {{ label }}</span>
  </Button>
  <p v-if="failed" role="alert" class="text-sm">Could not confirm the change. Refresh to check agent access.</p>
</template>
