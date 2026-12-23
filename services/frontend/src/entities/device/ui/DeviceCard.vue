<script setup lang="ts">
import { computed, ref } from "vue";
import { localDateTime } from "@/shared/lib/time/index.ts";
import type { Device } from "../model/device.ts";

const props = defineProps<{ device: Device }>();
const dialog = ref<HTMLDialogElement | null>(null);
const opened = ref(false);
const status = computed(() => props.device.approval === "approved" ? (props.device.online ? "Online" : "Offline") : props.device.approval);
function openDetails(): void {
  dialog.value?.showModal();
  opened.value = true;
}
function closeDetails(): void {
  dialog.value?.close();
  opened.value = false;
}
</script>
<template>
  <article class="panel device-card">
    <header class="device-card-heading">
      <div class="min-w-0"><h2>{{ device.label }}</h2><p class="muted text-sm">{{ device.platform }}</p></div>
      <span class="status-pill capitalize" :data-online="device.online"><span class="status-dot" aria-hidden="true" />{{ status }}</span>
    </header>
    <p class="muted text-sm">Last seen: <time v-if="device.lastSeen" :datetime="device.lastSeen" :title="device.lastSeen">{{ localDateTime(device.lastSeen) }}</time><span v-else>Never observed</span></p>
    <slot name="control" />
    <div class="flex flex-wrap items-center gap-2">
      <button type="button" class="rounded-md border px-3 py-1.5 text-sm" @click="openDetails">Details</button>
      <slot name="remove" />
    </div>
    <dialog ref="dialog" class="w-[min(94vw,42rem)] max-h-[85vh] overflow-y-auto rounded-xl border bg-background p-5 text-foreground shadow-xl backdrop:bg-black/60" :aria-label="`Details for ${device.label}`" @close="opened = false">
      <div class="flex items-center justify-between gap-3"><h2 class="text-lg font-semibold">{{ device.label }}</h2><button type="button" class="rounded-md border px-3 py-1 text-sm" @click="closeDetails">Close</button></div>
      <template v-if="opened">
        <dl class="device-metadata mt-4"><dt>Device ID</dt><dd class="break-all">{{ device.id }}</dd><dt>Enrollment</dt><dd>{{ device.approval }}</dd><dt>Connection</dt><dd>{{ status }}</dd><dt>Platform</dt><dd>{{ device.platform }}</dd><dt>Client version</dt><dd>{{ device.clientVersion ?? "Unknown" }}</dd><dt>Release channel</dt><dd>{{ device.releaseChannel ?? "Unknown" }}</dd><dt>Terminal</dt><dd>{{ device.capabilities.terminal ? "Available" : "Unavailable" }}</dd><dt>Files</dt><dd>{{ device.capabilities.files ? "Available" : "Unavailable" }}</dd><dt>HTTP proxy</dt><dd>{{ device.capabilities.proxy ? "Available" : "Unavailable" }}</dd></dl>
        <slot name="details" />
      </template>
    </dialog>
  </article>
</template>