<script setup lang="ts">
import type { Device } from "../model/device.ts";

const props = defineProps<{ device: Device }>();
</script>
<template>
  <article class="panel device-card">
    <header class="device-card-heading">
      <div><h2>{{ props.device.label }}</h2><p class="muted">{{ props.device.platform }}</p></div>
      <span class="status-pill" :data-online="props.device.online">{{ props.device.online ? "Online" : "Offline" }}</span>
    </header>
    <dl class="device-metadata">
      <dt>Device UUID</dt><dd><code>{{ props.device.id }}</code></dd>
      <dt>Enrollment</dt><dd>{{ props.device.approval }}</dd>
      <dt>Last seen</dt><dd>{{ props.device.lastSeen ?? "Never observed" }}</dd>
    </dl>
    <ul class="capabilities" aria-label="Current runtime capabilities">
      <li>{{ props.device.capabilities.terminal ? "Terminal available" : "Terminal unavailable" }}</li>
      <li>{{ props.device.capabilities.files ? "Files available" : "Files unavailable" }}</li>
      <li>{{ props.device.capabilities.proxy ? "Proxy available" : "Proxy unavailable" }}</li>
    </ul>
    <slot />
  </article>
</template>
