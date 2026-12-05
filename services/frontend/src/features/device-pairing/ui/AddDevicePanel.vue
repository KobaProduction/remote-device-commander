<script setup lang="ts">
import { ref } from "vue";
import { Button } from "@/shared/ui/button/index.ts";

const origin = globalThis.location.origin;
const hostedOrigin = "https://remote-device-commander.koba.nexus";
const launcher = `curl -fsSL "${origin}/scripts/connect.sh" | sh`;
const command = origin === hostedOrigin ? launcher : `${launcher} -s -- --server "${origin}"`;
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
    <p class="muted mt-3">On Linux, run this command on a device you control. It downloads the current Nightly for your architecture, checks its SHA-256 and starts a temporary session in the system temp directory:</p>
    <pre class="mt-2 overflow-auto rounded-md border border-border bg-background p-3 text-sm"><code>{{ command }}</code></pre>
    <div class="mt-2 flex items-center gap-2"><Button type="button" variant="outline" size="sm" @click="copyCommand">Copy command</Button><span role="status" class="muted text-sm">{{ copyState }}</span></div>
    <p class="muted mt-3 text-sm"><a href="/downloads" class="underline">Download portable binaries and installers</a> for Linux or Windows. Open the link printed by the client, sign in and enter its one-time verification code. The device will appear here after confirmation. No manual UUID or key generation is required. Each session uses a fresh identity. Disconnecting retires the device and the launcher removes its temporary files. For permanent access, install the matching system package and configure its service; the installed identity survives restarts.</p>
  </details>
</template>
