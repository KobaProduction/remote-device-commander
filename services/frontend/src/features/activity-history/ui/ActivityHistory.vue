<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, watch } from "vue";
import { localDateTime } from "@/shared/lib/time/index.ts";
import { Button } from "@/shared/ui/button/index.ts";
import { Pagination } from "@/shared/ui/pagination/index.ts";
import { type ActivityResult, fetchActivity } from "../api/history.ts";

const props = defineProps<{ deviceId?: string | null; deviceLabel?: string; deviceNames?: Record<string, string>; embedded?: boolean }>();
const busy = ref(false);
const result = ref<ActivityResult | null>(null);
const page = ref(1);
const size = ref(20);
const cursors = ref<(string | null)[]>([null]);
let pending: AbortController | null = null;

async function load(): Promise<void> {
  pending?.abort();
  const controller = new AbortController();
  pending = controller;
  busy.value = true;
  const response = await fetchActivity(controller.signal, size.value, cursors.value[page.value - 1] ?? null, props.deviceId ?? null);
  if (controller.signal.aborted) { return; }
  pending = null;
  result.value = response;
  busy.value = false;
}
function refresh(): Promise<void> {
  page.value = 1;
  cursors.value = [null];
  return load();
}
function next(): Promise<void> | undefined {
  if (busy.value || result.value?.kind !== "ready" || !result.value.nextCursor) { return; }
  cursors.value = [...cursors.value.slice(0, page.value), result.value.nextCursor];
  page.value += 1;
  return load();
}
function previous(): Promise<void> | undefined {
  if (busy.value || page.value <= 1) { return; }
  page.value -= 1;
  return load();
}
function resize(value: number): Promise<void> {
  size.value = value;
  return refresh();
}
const mcpPrefix = /^mcp\./u;
function label(kind: string): string {
  return kind.replace(mcpPrefix, "").replaceAll(".", " ").replaceAll("_", " ");
}
function deviceName(id: string | null | undefined): string {
  if (!id) { return "Account"; }
  return props.deviceNames?.[id] ?? (props.deviceId === id ? props.deviceLabel ?? id : id);
}
onMounted(refresh);
watch(() => props.deviceId, refresh);
onBeforeUnmount(() => pending?.abort());
</script>
<template>
  <section :class="embedded ? 'min-w-0' : 'panel activity-panel'" :aria-label="embedded ? 'Device activity' : undefined" :aria-labelledby="embedded ? undefined : 'activity-heading'" :aria-busy="busy">
    <div class="flex flex-wrap items-center justify-between gap-2">
      <h3 v-if="embedded" class="text-sm font-semibold">Recent activity</h3>
      <div v-else><h2 id="activity-heading">{{ props.deviceLabel ? props.deviceLabel + " activity" : "Account activity" }}</h2>
      <p class="muted text-sm">Retained operations and device lifecycle events. Times are local to your browser.</p></div>
      <Button type="button" variant="outline" size="sm" :disabled="busy" @click="refresh">Refresh activity</Button>
    </div>
    <p v-if="busy" role="status" class="muted mt-3">Loading activity…</p>
    <p v-else-if="result?.kind === 'unauthorized'" role="alert" class="mt-3 text-destructive">Sign in again to view your activity.</p>
    <p v-else-if="result?.kind === 'unavailable'" role="alert" class="mt-3 text-destructive">Unable to load activity. Retry.</p>
    <template v-else-if="result?.kind === 'ready'">
      <p v-if="result.items.length === 0" class="muted mt-3">No activity recorded for this selection.</p>
      <Pagination v-if="!embedded || page > 1 || Number(result.total) > size" :page="page" :size="size" :total="result.total" :has-next="result.nextCursor !== null" :busy="busy" @previous="previous" @next="next" @resize="resize" />
      <div v-if="result.items.length > 0" class="mt-3 overflow-x-auto">
        <table class="activity-table w-full text-left text-sm">
          <thead><tr class="border-b border-border"><th scope="col" class="p-2">Time (local)</th><th scope="col" class="p-2">Operation</th><th v-if="!props.deviceId" scope="col" class="p-2">Device</th><th scope="col" class="p-2">Result</th><th scope="col" class="p-2">Duration</th></tr></thead>
          <tbody><tr v-for="entry in result.items" :key="entry.id" class="border-b border-border">
            <td class="p-2 whitespace-nowrap" data-label="Time"><time :datetime="entry.recorded_at" :title="entry.recorded_at">{{ localDateTime(entry.recorded_at) }}</time></td>
            <td class="p-2 capitalize" data-label="Operation">{{ label(entry.kind) }}</td>
            <td v-if="!props.deviceId" class="p-2 break-all" data-label="Device" :title="entry.device_uuid ?? undefined">{{ deviceName(entry.device_uuid) }}</td>
            <td class="p-2 capitalize" data-label="Result">{{ entry.outcome ?? "Recorded" }}</td>
            <td class="p-2 whitespace-nowrap" data-label="Duration">{{ entry.duration_ms === null || entry.duration_ms === undefined ? "—" : entry.duration_ms + " ms" }}</td>
          </tr></tbody>
        </table>
      </div>
    </template>
    <div v-else-if="!busy && page > 1" class="mt-3"><Button type="button" variant="outline" @click="previous">Previous page</Button></div>
  </section>
</template>
