<script setup lang="ts">
import { onBeforeUnmount, ref } from "vue";
import { Button } from "@/shared/ui/button/index.ts";
import { type ActivityResult, fetchActivity } from "../api/history.ts";

const opened = ref(false);
const busy = ref(false);
const result = ref<ActivityResult | null>(null);
let pending: AbortController | null = null;

async function refresh(): Promise<void> {
  pending?.abort();
  const controller = new AbortController();
  pending = controller;
  busy.value = true;
  result.value = null;
  const response = await fetchActivity(controller.signal);
  if (controller.signal.aborted) {
    return;
  }
  pending = null;
  result.value = response;
  busy.value = false;
}

async function toggle(): Promise<void> {
  opened.value = !opened.value;
  if (opened.value) {
    await refresh();
  } else {
    pending?.abort();
    pending = null;
    result.value = null;
    busy.value = false;
  }
}

const mcpPrefix = /^mcp\./u;
function label(kind: string): string {
  return kind.replace(mcpPrefix, "").replaceAll(".", " ").replaceAll("_", " ");
}

onBeforeUnmount(() => pending?.abort());
</script>

<template>
  <section class="panel mt-6" aria-labelledby="activity-heading">
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div>
        <h2 id="activity-heading">Recent activity</h2>
        <p class="muted text-sm">Your latest device decisions and completed MCP calls. No command text or file contents are stored here.</p>
      </div>
      <Button type="button" variant="outline" :aria-expanded="opened" @click="toggle">{{ opened ? "Hide activity" : "Show activity" }}</Button>
    </div>
    <div v-if="opened" class="mt-4">
      <Button type="button" variant="outline" size="sm" :disabled="busy" @click="refresh">Refresh activity</Button>
      <p v-if="busy" role="status" class="muted mt-3">Loading activity…</p>
      <p v-else-if="result?.kind === 'unauthorized'" role="alert" class="mt-3 text-destructive">Sign in again to view your activity.</p>
      <p v-else-if="result?.kind === 'unavailable'" role="alert" class="mt-3 text-destructive">Activity is unavailable. Try again.</p>
      <template v-else-if="result?.kind === 'ready'">
        <p v-if="result.items.length === 0" class="muted mt-3">No activity recorded for your account.</p>
        <div v-else class="mt-3 overflow-x-auto">
          <table class="w-full text-left text-sm">
            <thead><tr class="border-b border-border"><th scope="col" class="p-2">Time (UTC)</th><th scope="col" class="p-2">Operation</th><th scope="col" class="p-2">Device</th><th scope="col" class="p-2">Result</th><th scope="col" class="p-2">Duration</th></tr></thead>
            <tbody>
              <tr v-for="entry in result.items" :key="entry.id" class="border-b border-border">
                <td class="p-2 whitespace-nowrap"><time :datetime="entry.recorded_at">{{ entry.recorded_at }}</time></td>
                <td class="p-2 capitalize">{{ label(entry.kind) }}</td>
                <td class="p-2 break-all">{{ entry.device_uuid ?? "—" }}</td>
                <td class="p-2">{{ entry.outcome ?? "Recorded" }}</td>
                <td class="p-2 whitespace-nowrap">{{ entry.duration_ms === null || entry.duration_ms === undefined ? "—" : entry.duration_ms + " ms" }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </template>
    </div>
  </section>
</template>
