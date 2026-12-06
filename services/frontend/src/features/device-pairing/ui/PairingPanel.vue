<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { Button } from "@/shared/ui/button/index.ts";
import { type Confirmation, confirmPairing, fetchPairing, type PairingPreview } from "../api/pairing.ts";
import { clearPairingLink } from "../lib/link.ts";

const props = defineProps<{ pairingId: string; csrfToken: string; linkCode?: string | null }>();
const emit = defineEmits<{ approved: [deviceId: string]; consumed: [] }>();
const preview = ref<PairingPreview | null>(null);
const loading = ref(true);
const busy = ref(false);
const linked = Boolean(props.linkCode);
const code = ref(props.linkCode ?? "");
const message = ref("");
const approved = ref(false);
const codePattern = /^[A-Fa-f0-9]{10}$/u;
const validCode = computed(() => codePattern.test(code.value.trim()));

function errorText(result: Confirmation): string {
  switch (result) {
    case "invalid-code": return "Incorrect or invalid pairing credential. Check the client console.";
    case "missing": return "The request expired or the client disconnected. Restart the client.";
    case "conflict": return "This device is already linked or is not released for pairing. Unlink it in the current account and start a new pairing.";
    case "unauthorized": return "Your session is no longer authorized. Sign in again.";
    default: return "Registration could not be completed. Check the server and client.";
  }
}

onMounted(async () => {
  clearPairingLink();
  emit("consumed");
  const result = await fetchPairing(props.pairingId);
  loading.value = false;
  if (result.kind === "ready") {
    preview.value = result.preview;
  } else {
    clearPairingLink();
    code.value = "";
    message.value = errorText(result.kind);
  }
});

async function confirm(): Promise<void> {
  if (busy.value || !validCode.value || !preview.value) {
    return;
  }
  busy.value = true;
  message.value = "";
  const result = await confirmPairing(props.pairingId, code.value, props.csrfToken);
  clearPairingLink();
  code.value = "";
  busy.value = false;
  if (result === "approved") {
    approved.value = true;
    emit("approved", preview.value.device_uuid);
  } else {
    message.value = linked ? `${errorText(result)} Use the pairing link or enter the code again to retry.` : errorText(result);
  }
}
</script>

<template>
  <section class="panel mb-6" aria-labelledby="pairing-heading">
    <h2 id="pairing-heading">Register this device</h2>
    <p v-if="loading" role="status" class="muted mt-2">Checking pairing request…</p>
    <div v-else-if="approved" role="status" class="mt-3">
      <p>Device registered to your account. The client will connect automatically.</p>
      <a href="/devices" class="mt-2 inline-block underline">Back to devices</a>
    </div>
    <template v-else>
      <div v-if="preview" class="mt-3 space-y-3">
        <p class="font-semibold">{{ preview.hostname }}</p>
        <dl class="device-metadata">
          <dt>Device UUID</dt><dd class="break-all">{{ preview.device_uuid }}</dd>
          <dt>Platform</dt><dd>{{ preview.os }} · {{ preview.architecture }}</dd>
          <dt>OS version</dt><dd>{{ preview.os_version || "Unavailable" }}</dd>
          <dt>CPU</dt><dd>{{ preview.cpu_model || "Unavailable" }} · {{ preview.logical_cpus || "Unknown" }} logical CPUs</dd>
          <dt>RAM (bytes)</dt><dd>{{ preview.memory_bytes === "0" ? "Unavailable" : preview.memory_bytes }}</dd>
          <dt>Client version</dt><dd>{{ preview.client_version }}</dd>
          <dt>Connection</dt><dd>{{ preview.temporary ? "Temporary (one session)" : "Permanent" }}</dd>
        </dl>
        <p class="muted text-sm">Confirm only a device you control. Registration grants this account remote terminal and file access under the client’s OS permissions.</p>
        <form class="space-y-3" @submit.prevent="confirm">
          <template v-if="!linked">
            <label for="pairing-code" class="block text-sm font-medium">Verification code from the RDC Client console</label>
            <input id="pairing-code" v-model="code" autocomplete="off" spellcheck="false" maxlength="10" class="w-full max-w-xs rounded-md border border-border bg-background px-3 py-2 font-mono" />
          </template>
          <p v-else class="text-sm font-medium">Ready to confirm this device.</p>
          <div class="flex flex-wrap gap-2">
            <Button type="submit" :disabled="busy || !validCode">{{ busy ? "Registering…" : "Confirm device" }}</Button>
            <a href="/devices" class="self-center text-sm underline" @click="clearPairingLink">Cancel</a>
          </div>
        </form>
      </div>
      <p v-if="message" role="alert" class="mt-3 text-destructive">{{ message }}</p>
    </template>
  </section>
</template>
