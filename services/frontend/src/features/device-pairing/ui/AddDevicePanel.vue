<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { Button } from "@/shared/ui/button/index.ts";
import { lookupPairing } from "../api/pairing.ts";

const props = defineProps<{ csrfToken?: string }>();
const emit = defineEmits<{ located: [id: string, code: string] }>();
const code = ref("");
const looking = ref(false);
const lookupMessage = ref("");
const codePattern = /^[A-Fa-f0-9]{10}$/u;
const codeValid = computed(() => codePattern.test(code.value.trim()));
const lookupMessages = { missing: "Code not found or expired. Check the client console.", limited: "Too many lookup attempts. Try again shortly.", "invalid-code": "Enter a valid verification code.", unauthorized: "Sign in again before pairing.", unavailable: "Pairing lookup is unavailable." } as const;
async function locate(): Promise<void> {
  if (!props.csrfToken || looking.value || !codeValid.value) { return; }
  looking.value = true;
  lookupMessage.value = "";
  const secret = code.value.trim().toUpperCase();
  const result = await lookupPairing(secret, props.csrfToken);
  looking.value = false;
  if (result.kind === "located") {
    code.value = "";
    emit("located", result.id, secret);
  } else {
    lookupMessage.value = lookupMessages[result.kind];
  }
}

const origin = globalThis.location.origin;
const hostedOrigin = "https://remote-device-commander.koba.nexus";
const channel = ref<"stable" | "nightly">("stable");
const mode = ref<"portable" | "install">("portable");
const source = ref<"hosted" | "github">("hosted");
const copyState = ref("");
const command = computed(() => {
  const args: string[] = [];
  if (channel.value === "nightly") {
    args.push("--nightly");
  }
  if (mode.value === "install") {
    args.push("--install");
  }
  if (source.value === "github" || origin !== hostedOrigin) {
    args.push("--server", `"${origin}"`);
  }
  const shell = mode.value === "install" ? "sudo sh" : "sh";
  const url = source.value === "github"
    ? "https://raw.githubusercontent.com/KobaProduction/remote-device-commander/main/services/frontend/public/scripts/connect.sh"
    : `${origin}/scripts/connect.sh`;
  const launcher = `curl -fL --progress-bar --connect-timeout 15 --max-time 60 "${url}" | ${shell}`;
  if (args.length === 0) {
    return launcher;
  }
  return `${launcher} -s -- ${args.join(" ")}`;
});
const downloads = computed(() => channel.value === "nightly" ? "/downloads/nightly" : "/downloads");
watch(command, () => { copyState.value = ""; });
async function copyCommand(): Promise<void> {
  try {
    await navigator.clipboard.writeText(command.value);
    copyState.value = "Copied";
  } catch {
    copyState.value = "Copy unavailable. Select the command manually.";
  }
}
</script>
<template>
  <details class="panel mb-4">
    <summary class="cursor-pointer font-semibold">Add device</summary>
    <form v-if="csrfToken" class="mt-3 space-y-2" @submit.prevent="locate">
      <label for="manual-pairing-code" class="block text-sm font-medium">Verification code from the device</label>
      <div class="flex flex-wrap gap-2">
        <input id="manual-pairing-code" v-model="code" autocomplete="off" spellcheck="false" maxlength="10" class="w-full max-w-xs rounded-md border border-border bg-background px-3 py-2 font-mono" />
        <Button type="submit" :disabled="looking || !codeValid">{{ looking ? "Checking…" : "Find device" }}</Button>
      </div>
      <p v-if="lookupMessage" role="alert" class="text-sm text-destructive">{{ lookupMessage }}</p>
    </form>
    <p class="muted mt-3">Or start a client: select a release channel, connection mode and launcher source for Linux.</p>
    <div class="mt-3 flex flex-wrap gap-3">
      <label class="flex flex-col gap-1 text-sm" for="rdc-release-channel">Release channel
        <select id="rdc-release-channel" v-model="channel" class="rounded-md border border-border bg-background px-3 py-2">
          <option value="stable">Stable</option>
          <option value="nightly">Nightly</option>
        </select>
      </label>
      <label class="flex flex-col gap-1 text-sm" for="rdc-connection-mode">Connection mode
        <select id="rdc-connection-mode" v-model="mode" class="rounded-md border border-border bg-background px-3 py-2">
          <option value="portable">Portable (temporary)</option>
          <option value="install">Install (persistent)</option>
        </select>
      </label>
      <label class="flex flex-col gap-1 text-sm" for="rdc-launcher-source">Launcher source
        <select id="rdc-launcher-source" v-model="source" class="rounded-md border border-border bg-background px-3 py-2">
          <option value="hosted">RDC server</option>
          <option value="github">GitHub (main)</option>
        </select>
      </label>
    </div>
    <p v-if="source === 'github'" class="muted mt-3 text-sm">Fetch the launcher directly from GitHub. The selected release channel and connection mode remain unchanged; registration still requires access to this RDC server.</p>
    <p v-if="channel === 'stable'" class="muted mt-3 text-sm">Requires a published Stable release. If none exists, choose Nightly explicitly.</p>
    <p v-else class="muted mt-3 text-sm">Nightly is a tested development build, not a Stable release.</p>
    <pre class="mt-2 overflow-auto rounded-md border border-border bg-background p-3 text-sm"><code>{{ command }}</code></pre>
    <div class="mt-2 flex items-center gap-2"><Button type="button" variant="outline" size="sm" @click="copyCommand">Copy command</Button><span role="status" class="muted text-sm">{{ copyState }}</span></div>
    <p v-if="mode === 'portable'" class="muted mt-3 text-sm">The launcher verifies the download and starts a fresh temporary identity. Open its private link or enter the verification code above. Disconnecting retires the device and removes launcher-owned files.</p>
    <p v-else class="muted mt-3 text-sm">The installer requires root. Fresh installs enable the service at boot. Alpine requires a trusted package signature.</p>
    <div v-if="mode === 'install'" class="mt-3 space-y-2 text-sm">
      <p>For a new device, run this command as root and approve the link. The service starts automatically.</p>
      <pre class="overflow-auto rounded-md border p-3"><code>remote-device-commander register{{ origin === hostedOrigin ? "" : ` --server "${origin}"` }}</code></pre>
      <p>Manage the service as needed.</p>
      <pre class="overflow-auto rounded-md border p-3"><code>remote-device-commander start
remote-device-commander status
remote-device-commander stop</code></pre>
      <p class="muted">Stopping keeps the registration. Removing the package requests permanent revocation. Keep the device online during removal.</p>
    </div>
    <p class="muted mt-3 text-sm"><a :href="downloads" class="underline">Download selected channel binaries and installers</a> for Linux or Windows.</p>
  </details>
</template>
