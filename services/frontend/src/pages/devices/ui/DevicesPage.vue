<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted } from "vue";
import { DeviceCard, useDeviceInventory } from "@/entities/device/index.ts";
import { AuthControl } from "@/features/auth-session/index.ts";
import { Button } from "@/shared/ui/button/index.ts";

const inventory = useDeviceInventory();
const errorHeading = computed(() => inventory.status === "unauthorized" ? "Authentication required" : "Inventory unavailable");
onMounted(async () => {
  await inventory.load();
});
onBeforeUnmount(() => { inventory.clear(); });
</script>

<template>
  <section aria-labelledby="devices-heading" :aria-busy="inventory.status === 'loading'">
    <div class="page-heading">
      <div><p class="eyebrow">Workspace</p><h1 id="devices-heading">Devices</h1><p class="muted">Authorized devices and their current capabilities.</p></div>
      <Button type="button" variant="outline" :disabled="inventory.status === 'loading'" @click="inventory.load()">Refresh</Button>
    </div>
    <AuthControl v-if="inventory.status === 'unauthorized' || inventory.status === 'ready'" />
    <p v-if="inventory.status === 'loading'" role="status" class="panel" aria-live="polite">Loading authorized devices…</p>
    <div v-else-if="inventory.status !== 'ready' && inventory.status !== 'idle'" class="panel empty-state" role="alert">
      <h2>{{ errorHeading }}</h2><p>{{ inventory.message }}</p>
      <p v-if="inventory.requestId"><small>Request: {{ inventory.requestId }}</small></p>
      <p v-if="inventory.status === 'unauthorized'"><small>Browser sign-in must be configured on the server. No credentials are stored in this console.</small></p>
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
