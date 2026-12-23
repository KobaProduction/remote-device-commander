<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import { createManagementClient } from "@/shared/api/index.ts";
import { Button } from "@/shared/ui/button/index.ts";

const props = defineProps<{
  deviceId: string;
  label: string;
  csrfToken: string;
  controlEnabled: boolean;
}>();
const emit = defineEmits<{ renamed: [label: string] }>();
const alias = ref(props.label);
const savedName = ref(props.label);
const limit = ref(4);
const savedLimit = ref<number | null>(null);
const loadingLimit = ref(false);
const busy = ref(false);
const message = ref("");
const failed = ref(false);
const limits = Array.from({ length: 10 }, (_, index) => index + 1);
const nameChanged = computed(() => alias.value.trim() !== savedName.value);
const limitChanged = computed(() => props.controlEnabled && savedLimit.value !== null && limit.value !== savedLimit.value);
const dirty = computed(() => nameChanged.value || limitChanged.value);

watch(() => props.label, value => {
  alias.value = value;
  savedName.value = value;
});
watch(() => props.controlEnabled, enabled => {
  if (enabled && savedLimit.value === null) {
    loadLimit();
  }
});
onMounted(() => {
  if (props.controlEnabled) {
    loadLimit();
  }
});

async function loadLimit(): Promise<void> {
  loadingLimit.value = true;
  try {
    const client = createManagementClient(globalThis.location.origin);
    const response = await client.GET("/api/v1/devices/{device_uuid}/terminal-limit", {
      params: { path: { device_uuid: props.deviceId } },
    });
    const value = response.data?.terminal_limit;
    if (!response.response.ok || typeof value !== "number" || !limits.includes(value)) {
      throw new Error("limit");
    }
    limit.value = value;
    savedLimit.value = value;
  } catch {
    failed.value = true;
    message.value = "Terminal settings could not be loaded.";
  } finally {
    loadingLimit.value = false;
  }
}

async function saveAlias(name: string): Promise<void> {
  const client = createManagementClient(globalThis.location.origin);
  const response = await client.PUT("/api/v1/devices/{device_uuid}/alias", {
    params: {
      path: { device_uuid: props.deviceId },
      header: { "x-rdc-csrf": props.csrfToken },
    },
    body: { alias: name },
  });
  if (response.response.status !== 204) {
    throw new Error(response.response.status === 400 ? "Invalid or already used device name." : "Unable to save device name.");
  }
  savedName.value = name;
  emit("renamed", name);
}

async function saveLimit(): Promise<void> {
  const client = createManagementClient(globalThis.location.origin);
  const response = await client.PUT("/api/v1/devices/{device_uuid}/terminal-limit", {
    params: {
      path: { device_uuid: props.deviceId },
      header: { "x-rdc-csrf": props.csrfToken },
    },
    body: { terminal_limit: limit.value },
  });
  if (response.response.status !== 204) {
    throw new Error("Unable to save terminal slots.");
  }
  savedLimit.value = limit.value;
}

async function save(): Promise<void> {
  const name = alias.value.trim();
  if (busy.value || !dirty.value) {
    return;
  }
  if (nameChanged.value && (!name || name.length > 128)) {
    failed.value = true;
    message.value = "Enter a device name of 1–128 characters.";
    return;
  }
  busy.value = true;
  failed.value = false;
  message.value = "";
  try {
    const savingLimit = limitChanged.value;
    if (nameChanged.value) {
      await saveAlias(name);
    }
    if (savingLimit) {
      await saveLimit();
    }
    message.value = savingLimit ? "Settings saved. Terminal slot changes apply on reconnect." : "Settings saved.";
  } catch (error) {
    failed.value = true;
    message.value = error instanceof Error ? error.message : "Unable to save settings.";
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <form class="space-y-4" @submit.prevent="save">
    <div class="space-y-1.5">
      <label :for="`device-name-${deviceId}`" class="text-sm font-medium">Device name</label>
      <input :id="`device-name-${deviceId}`" v-model="alias" maxlength="128" autocomplete="off" class="flex h-9 w-full rounded-md border border-input bg-background px-3 text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring" />
    </div>
    <div v-if="controlEnabled" class="flex items-center justify-between gap-3">
      <div>
        <label :for="`terminal-slots-${deviceId}`" class="text-sm font-medium">Terminal slots</label>
        <p class="text-xs text-muted-foreground">Applies on reconnect.</p>
      </div>
      <select :id="`terminal-slots-${deviceId}`" v-model.number="limit" class="h-9 rounded-md border border-input bg-background px-3 text-sm" :disabled="loadingLimit || savedLimit === null || busy">
        <option v-for="choice in limits" :key="choice" :value="choice">{{ choice }}</option>
      </select>
    </div>
    <p v-else class="text-xs text-muted-foreground">Enable control to configure terminal slots.</p>
    <div class="flex items-center justify-end gap-3">
      <p v-if="message" :role="failed ? 'alert' : 'status'" :class="failed ? 'text-destructive' : 'text-muted-foreground'" class="mr-auto text-xs">{{ message }}</p>
      <Button type="submit" size="sm" :disabled="busy || loadingLimit || !dirty">{{ busy ? "Saving…" : "Save changes" }}</Button>
    </div>
  </form>
</template>
