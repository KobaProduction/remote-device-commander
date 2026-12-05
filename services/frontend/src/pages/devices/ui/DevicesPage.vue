<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { DeviceCard, useDeviceInventory } from "@/entities/device/index.ts";
import { ActivityHistory } from "@/features/activity-history/index.ts";
import { AuthControl } from "@/features/auth-session/index.ts";
import { AddDevicePanel, PairingPanel, pairingLocator } from "@/features/device-pairing/index.ts";
import { UnlinkAllDevices, UnlinkDevice } from "@/features/device-unlink/index.ts";
import { Button } from "@/shared/ui/button/index.ts";

const props = defineProps<{ loginError?: unknown; pairing?: unknown }>();
const pairingId = computed(() => pairingLocator(props.pairing));
const csrfToken = ref<string | null>(null);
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
    <AuthControl v-if="inventory.status === 'unauthorized' || inventory.status === 'ready' || pairingId" :login-error="loginError" :pairing-id="pairingId" @session="csrfToken = $event" />
    <PairingPanel v-if="pairingId && csrfToken" :key="pairingId" :pairing-id="pairingId" :csrf-token="csrfToken" @approved="inventory.followPairing($event)" />
    <AddDevicePanel v-if="csrfToken && !pairingId" />
    <p v-if="inventory.status === 'loading'" role="status" class="panel" aria-live="polite">Loading authorized devices…</p>
    <div v-else-if="inventory.status !== 'ready' && inventory.status !== 'idle' && inventory.status !== 'unauthorized'" class="panel empty-state" role="alert">
      <h2>Inventory unavailable</h2><p>{{ inventory.message }}</p>
      <details v-if="inventory.requestId" class="mt-3 text-sm"><summary>Troubleshooting</summary><p>Request: {{ inventory.requestId }}</p></details>
    </div>
    <div v-else-if="inventory.status === 'ready' && inventory.devices.length === 0" class="panel empty-state" role="status">
      <h2>No devices available</h2><p>Start a client on your device and open its registration link to add it to your account.</p>
    </div>
    <UnlinkAllDevices v-if="csrfToken && inventory.status === 'ready' && inventory.devices.length > 0" :csrf-token="csrfToken" @removed="inventory.load()" />
    <div v-if="inventory.devices.length > 0" class="device-grid">
      <DeviceCard v-for="device in inventory.devices" :key="device.id" :device="device">
        <UnlinkDevice v-if="csrfToken" :device-id="device.id" :label="device.label" :csrf-token="csrfToken" @removed="inventory.load()" />
      </DeviceCard>
    </div>
    <ActivityHistory v-if="csrfToken && inventory.status === 'ready'" />
    <Button v-if="inventory.nextCursor" type="button" class="mt-4" variant="outline" :disabled="inventory.status === 'loading'" @click="inventory.load(inventory.nextCursor)">Load more devices</Button>
  </section>
</template>
