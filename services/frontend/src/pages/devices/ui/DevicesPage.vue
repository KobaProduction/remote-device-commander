<script setup lang="ts">
import { onBeforeUnmount, onMounted } from "vue";
import { DeviceCard, useDeviceInventory } from "@/entities/device/index.ts";
import { AuthControl } from "@/features/auth-session/index.ts";
import { Button } from "@/shared/ui/button/index.ts";

defineProps<{ loginError?: unknown }>();
const inventory = useDeviceInventory();
onMounted(async () => {
  await inventory.load();
});
onBeforeUnmount(() => { inventory.clear(); });
</script>

<template>
  <section aria-labelledby="devices-heading" :aria-busy="inventory.status === 'loading'">
    <div class="page-heading">
      <div><p class="eyebrow">Workspace</p><h1 id="devices-heading">Devices</h1><p class="muted">Authorized devices and their current capabilities.</p></div>
      <Button v-if="inventory.status !== 'unauthorized'" type="button" variant="outline" :disabled="inventory.status === 'loading'" @click="inventory.load()">Refresh</Button>
    </div>
    <AuthControl v-if="inventory.status === 'unauthorized' || inventory.status === 'ready'" :login-error="loginError" />
    <p v-if="inventory.status === 'loading'" role="status" class="panel" aria-live="polite">Loading authorized devices…</p>
    <div v-else-if="inventory.status !== 'ready' && inventory.status !== 'idle' && inventory.status !== 'unauthorized'" class="panel empty-state" role="alert">
      <h2>Inventory unavailable</h2><p>{{ inventory.message }}</p>
      <details v-if="inventory.requestId" class="mt-3 text-sm"><summary>Troubleshooting</summary><p>Request: {{ inventory.requestId }}</p></details>
    </div>
    <div v-else-if="inventory.status === 'ready' && inventory.devices.length === 0" class="panel empty-state" role="status">
      <h2>No devices available</h2><p>There are no devices currently visible to your account.</p>
    </div>
    <div v-if="inventory.devices.length > 0" class="device-grid">
      <DeviceCard v-for="device in inventory.devices" :key="device.id" :device="device" />
    </div>
    <Button v-if="inventory.nextCursor" type="button" class="mt-4" variant="outline" :disabled="inventory.status === 'loading'" @click="inventory.load(inventory.nextCursor)">Load more devices</Button>
  </section>
</template>
