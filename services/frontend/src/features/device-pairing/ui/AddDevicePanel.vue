<script setup lang="ts">
import { ref } from "vue";
import { Button } from "@/shared/ui/button/index.ts";

const command = `rdc-client --portable --server ${globalThis.location.origin}`;
const copyState = ref("");
async function copyCommand(): Promise<void> {
  try {
    await navigator.clipboard.writeText(command);
    copyState.value = "Copied";
  } catch {
    copyState.value = "Copy unavailable. Select the command manually.";
  }
}
</script>
<template>
  <details class="panel mb-4">
    <summary class="cursor-pointer font-semibold">Add device</summary>
    <p class="muted mt-3">Start the RDC Client executable on a device you control. For portable use:</p>
    <pre class="mt-2 overflow-auto rounded-md border border-border bg-background p-3 text-sm"><code>{{ command }}</code></pre>
    <div class="mt-2 flex items-center gap-2"><Button type="button" variant="outline" size="sm" @click="copyCommand">Copy command</Button><span role="status" class="muted text-sm">{{ copyState }}</span></div>
    <p class="muted mt-3 text-sm">When running a downloaded binary rather than a PATH-installed client, use ./rdc-client on Linux or .\rdc-client.exe on Windows. Open the link printed by the client, sign in and enter its one-time verification code. The device will appear here after confirmation. No manual UUID or key generation is required. To restore a removed account link, add --pair.</p>
  </details>
</template>
