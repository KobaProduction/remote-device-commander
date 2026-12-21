<script setup lang="ts">
import { computed } from "vue";
import { localDateTime } from "@/shared/lib/time/index.ts";
import type { Device } from "../model/device.ts";

const props = defineProps<{ device: Device }>();
const capabilities = computed(() => [
  { label: "Terminal", enabled: props.device.capabilities.terminal },
  { label: "Files", enabled: props.device.capabilities.files },
  { label: "HTTP proxy", enabled: props.device.capabilities.proxy },
]);
const status = computed(() => props.device.approval === "approved" ? (props.device.online ? "Online" : "Offline") : props.device.approval);
</script>
<template>
  <article class="panel device-card">
    <header class="device-card-heading">
      <div class="min-w-0"><h2>{{ props.device.label }}</h2><p class="muted text-sm">{{ props.device.platform }}</p></div>
      <span class="status-pill capitalize" :data-online="props.device.online"><span class="status-dot" aria-hidden="true"/>{{ status }}</span>
    </header>
    <p class="muted text-sm">Last seen: <time v-if="props.device.lastSeen" :datetime="props.device.lastSeen" :title="props.device.lastSeen">{{ localDateTime(props.device.lastSeen) }}</time><span v-else>Never observed</span></p>
    <p v-if="!props.device.controlEnabled" class="text-sm" role="status">
      <strong>Agent control disabled in this panel.</strong>
      {{ props.device.online ? "The device is still connected." : "Control stays disabled when it reconnects." }}
    </p>
    <ul class="capabilities" aria-label="Current runtime capabilities">
      <li v-for="capability in capabilities" :key="capability.label" class="capability" :data-enabled="capability.enabled" :title="capability.enabled ? 'Enabled on current connection' : 'Not enabled on current connection'">
        <span aria-hidden="true">{{ capability.enabled ? "✓" : "–" }}</span> {{ capability.label }}<span class="sr-only">{{ capability.enabled ? " enabled" : " unavailable" }}</span>
      </li>
    </ul>
    <details class="device-details"><summary>Connection details</summary>
      <dl class="device-metadata"><dt>Device ID</dt><dd><code>{{ props.device.id }}</code></dd><dt>Enrollment</dt><dd>{{ props.device.approval }}</dd></dl>
    </details>
    <slot />
  </article>
</template>
