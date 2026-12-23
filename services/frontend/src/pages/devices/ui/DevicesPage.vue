<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useRouter } from "vue-router";
import { DeviceCard, useDeviceInventory } from "@/entities/device/index.ts";
import { ActivityHistory } from "@/features/activity-history/index.ts";
import { AgentGuidance } from "@/features/agent-guidance/index.ts";
import { AuthControl, useBrowserAccount } from "@/features/auth-session/index.ts";
import { AddDevicePanel, capturePairingLink, clearPairingLink, PairingPanel, pairingLocator } from "@/features/device-pairing/index.ts";
import { UnlinkAllDevices, UnlinkDevice } from "@/features/device-unlink/index.ts";
import { Button } from "@/shared/ui/button/index.ts";
import { Pagination } from "@/shared/ui/pagination/index.ts";

import DeviceControl from "./DeviceControl.vue";
import DeviceSettings from "./DeviceSettings.vue";

const props = defineProps<{ loginError?: unknown; pairing?: unknown }>();
const localDemo = import.meta.env.VITE_RDC_LOCAL_UI_DEMO === "1";
const router = useRouter();
const pairingNotice = ref("");
const routePairingId = computed(() => pairingLocator(props.pairing));
const manualPairingId = ref<string | null>(null);
const pairingId = computed(() => routePairingId.value ?? manualPairingId.value);
const linkCode = ref<string | null>(null);
watch(routePairingId, id => {
  manualPairingId.value = null;
  if (id) { pairingNotice.value = ""; }
  linkCode.value = capturePairingLink(id);
}, { immediate: true });
function selectPairing(id: string, code: string): void {
  pairingNotice.value = "";
  linkCode.value = code;
  manualPairingId.value = id;
}
const account = useBrowserAccount();
const csrfToken = computed(() => account.csrfToken);
const inventory = useDeviceInventory();
function closePairing(notice: string) {
  clearPairingLink();
  manualPairingId.value = null;
  linkCode.value = null;
  pairingNotice.value = notice;
  if (routePairingId.value) {
    const { path, query } = router.currentRoute.value;
    router.replace({ path, query: { ...query, pairing: undefined }, hash: "" });
  }
}
function approved(deviceId: string) {
  closePairing("Device registered.");
  inventory.followPairing(deviceId);
}
const view = ref<"devices" | "activity" | "guidance">("devices");
const selected = ref<{ id: string; label: string } | null>(null);
const names = computed(() => Object.fromEntries(inventory.devices.map(device => [device.id, device.label])));
function showActivity(device: { id: string; label: string } | null): void {
  selected.value = device;
  view.value = "activity";
}
onMounted(() => inventory.first());
onBeforeUnmount(() => {
  inventory.clear();
  // RouterView can remount when authentication finishes loading. The pairing
  // credential belongs to the pending transaction, not this component instance.
  // Only explicit confirmation, cancellation or invalidation may consume it.
});
</script>

<template>
  <section aria-labelledby="devices-heading">
    <div class="page-heading">
      <div><h1 id="devices-heading">Devices</h1><p v-if="inventory.status === 'ready'" class="muted">{{ BigInt(inventory.total).toLocaleString() }} registered to your account</p><p v-else class="muted">Manage your remote devices.</p><p v-if="localDemo" class="text-xs text-muted-foreground">Local demo: online states, capabilities and activity are simulated; no real client is connected.</p></div>
      <Button v-if="inventory.status !== 'unauthorized' && view === 'devices'" type="button" variant="outline" :disabled="inventory.status === 'loading'" @click="inventory.first()">Refresh</Button>
    </div>
    <AuthControl v-if="inventory.status === 'unauthorized' || pairingId || (inventory.status === 'ready' && !csrfToken) || account.state.kind === 'unauthenticated'" :login-error="loginError" :pairing-id="pairingId" />
    <PairingPanel v-if="pairingId && csrfToken" :key="pairingId" :pairing-id="pairingId" :link-code="linkCode" :csrf-token="csrfToken" @consumed="linkCode = null" @approved="approved" @closed="closePairing" />
    <div v-if="pairingNotice && csrfToken && !pairingId" class="panel mb-3 flex items-center justify-between gap-3">
      <p role="status" class="text-sm">{{ pairingNotice }}</p>
      <Button type="button" size="sm" variant="ghost" @click="pairingNotice = ''">Dismiss</Button>
    </div>
    <nav v-if="csrfToken" class="section-nav" aria-label="Device views">
      <Button type="button" :variant="view === 'devices' ? 'secondary' : 'ghost'" :aria-pressed="view === 'devices'" @click="view = 'devices'">My devices</Button>
      <Button type="button" :variant="view === 'activity' ? 'secondary' : 'ghost'" :aria-pressed="view === 'activity'" @click="showActivity(null)">Activity</Button>
      <Button type="button" :variant="view === 'guidance' ? 'secondary' : 'ghost'" :aria-pressed="view === 'guidance'" @click="view = 'guidance'">Agent instructions</Button>
    </nav>
    <template v-if="view === 'devices'">
      <AddDevicePanel v-if="csrfToken && !pairingId" :csrf-token="csrfToken" @located="selectPairing" />
      <p v-if="inventory.status === 'loading'" role="status" class="panel" aria-live="polite">Loading authorized devices…</p>
      <div v-else-if="inventory.status !== 'ready' && inventory.status !== 'idle' && inventory.status !== 'unauthorized'" class="panel empty-state" role="alert">
        <h2>Inventory unavailable</h2><p>{{ inventory.message }}</p>
        <details v-if="inventory.requestId" class="mt-3 text-sm"><summary>Troubleshooting</summary><p>Request: {{ inventory.requestId }}</p></details>
        <Button v-if="inventory.page > 1" type="button" variant="outline" @click="inventory.previous()">Previous page</Button>
      </div>
      <div v-else-if="inventory.status === 'ready' && inventory.devices.length === 0" class="panel empty-state" role="status">
        <h2>{{ inventory.total === "0" ? "No devices available" : "No devices on this page" }}</h2><p>Start a client on your device to register it, or refresh the inventory.</p>
      </div>
      <Pagination v-if="inventory.status === 'ready'" :page="inventory.page" :size="inventory.pageSize" :total="inventory.total" :has-next="inventory.nextCursor !== null" :busy="false" @previous="inventory.previous()" @next="inventory.next()" @resize="inventory.resize($event)" />
      <div v-if="account.state.kind === 'authenticated' && inventory.status === 'ready' && inventory.devices.length > 0" class="grid grid-cols-1 items-stretch gap-3 md:grid-cols-2 xl:grid-cols-3">
        <DeviceCard v-for="device in inventory.devices" :key="device.id" :device="device">
          <template v-if="csrfToken" #control>
            <DeviceControl :device-id="device.id" :label="device.label" :enabled="device.controlEnabled" :csrf-token="csrfToken" @changed="inventory.setControl(device.id, $event)" />

          </template>
          <template v-if="csrfToken" #remove><UnlinkDevice :device-id="device.id" :label="device.label" :csrf-token="csrfToken" @removed="inventory.first()" /></template>
          <template v-if="csrfToken" #settings>
            <DeviceSettings :device-id="device.id" :label="device.label" :csrf-token="csrfToken" :control-enabled="device.controlEnabled" @renamed="inventory.setLabel(device.id, $event)" />
          </template>
          <template v-if="csrfToken" #activity>
            <ActivityHistory embedded :device-id="device.id" :device-label="device.label" :device-names="names" />
          </template>
        </DeviceCard>
      </div>
      <UnlinkAllDevices v-if="csrfToken && inventory.status === 'ready' && inventory.total !== '0'" :csrf-token="csrfToken" @removed="inventory.first()" />
    </template>
    <AgentGuidance v-else-if="view === 'guidance' && csrfToken" :key="csrfToken" :csrf-token="csrfToken" />
    <template v-else-if="csrfToken">
      <div v-if="selected" class="mb-3"><Button type="button" variant="ghost" size="sm" @click="showActivity(null)">All account activity</Button></div>
      <ActivityHistory :key="selected?.id ?? 'account'" :device-id="selected?.id ?? null" :device-label="selected?.label ?? ''" :device-names="names" />
    </template>
  </section>
</template>
