<script setup lang="ts">
import { ref } from "vue";
import { createManagementClient } from "@/shared/api/index.ts";
import { Button } from "@/shared/ui/button/index.ts";

const props = defineProps<{ deviceId: string; label: string; csrfToken: string }>();
const emit = defineEmits<{ renamed: [label: string] }>();
const alias = ref(props.label);
const busy = ref(false);
const errorMessage = ref("");
async function save(): Promise<void> {
  const name = alias.value.trim();
  if (busy.value || !name || name.length > 128 || name === props.label) { return; }
  busy.value = true;
  errorMessage.value = "";
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.PUT("/api/v1/devices/{device_uuid}/alias", {
      params: {
        path: { device_uuid: props.deviceId },
        header: { "x-rdc-csrf": props.csrfToken },
      },
      body: { alias: name },
    });
    if (result.response.status === 204) {
      emit("renamed", name);
    } else {
      errorMessage.value = result.response.status === 400
        ? "Invalid or already used device name."
        : "Unable to rename this device.";
    }
  } catch {
    errorMessage.value = "Unable to rename this device.";
  } finally {
    busy.value = false;
  }
}
</script>
<template>
  <form class="mt-4 space-y-2" @submit.prevent="save">
    <label :for="`alias-${deviceId}`" class="block text-sm font-medium">Device name</label>
    <div class="flex items-center gap-2">
      <input :id="`alias-${deviceId}`" v-model="alias" maxlength="128" class="min-w-0 flex-1 rounded-md border bg-background px-3 py-2 text-sm" autocomplete="off" />
      <Button type="submit" size="sm" :disabled="busy || !alias.trim() || alias.trim() === label">Save name</Button>
    </div>
    <p v-if="errorMessage" role="alert" class="text-sm text-destructive">{{ errorMessage }}</p>
  </form>
</template>
