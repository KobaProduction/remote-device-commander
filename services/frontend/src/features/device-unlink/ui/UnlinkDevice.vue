<script setup lang="ts">
import { ref } from "vue";
import { Button } from "@/shared/ui/button/index.ts";
import { unlinkDevice } from "../api/unlink.ts";

const props = defineProps<{ deviceId: string; label: string; csrfToken: string }>();
const emit = defineEmits<{ removed: [] }>();
const confirming = ref(false);
const dialog = ref<HTMLDialogElement | null>(null);
function askRemove(): void {
  confirming.value = true;
  dialog.value?.showModal();
}
function cancelRemove(): void {
  if (busy.value) { return; }
  dialog.value?.close();
  confirming.value = false;
}
const busy = ref(false);
const failed = ref(false);

async function remove(): Promise<void> {
  if (busy.value || !confirming.value) {
    return;
  }
  busy.value = true;
  failed.value = false;
  const success = await unlinkDevice(props.deviceId, props.csrfToken);
  busy.value = false;
  if (success) {
    cancelRemove();
    emit("removed");
  } else {
    failed.value = true;
  }
}
</script>
<template>
  <div class="min-w-0">
    <Button type="button" size="sm" variant="outline" @click="askRemove">Remove device</Button>
    <dialog ref="dialog" class="w-[min(94vw,28rem)] rounded-xl border bg-background p-5 text-foreground shadow-xl backdrop:bg-black/60" :aria-label="`Remove ${label}`" @close="confirming = false">
      <div class="space-y-2">
      <p class="text-sm">Remove {{ props.label }} from your account? Your access will end. The device can be linked to another account after a fresh confirmation. Local files and device identity are preserved.</p>
      <div class="flex flex-wrap gap-2">
        <Button type="button" size="sm" variant="destructive" :disabled="busy" @click="remove">{{ busy ? "Removing…" : "Remove from account" }}</Button>
        <Button type="button" size="sm" variant="outline" :disabled="busy" @click="cancelRemove">Cancel</Button>
      </div>
      <p v-if="failed" role="alert" class="text-sm text-destructive">Unable to remove the device. Refresh and retry.</p>
      </div>
    </dialog>
  </div>
</template>
