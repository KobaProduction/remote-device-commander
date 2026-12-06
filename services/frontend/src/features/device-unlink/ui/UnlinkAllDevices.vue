<script setup lang="ts">
import { ref } from "vue";
import { Button } from "@/shared/ui/button/index.ts";
import { unlinkAllDevices } from "../api/unlink.ts";

const props = defineProps<{ csrfToken: string }>();
const emit = defineEmits<{ removed: [] }>();
const confirming = ref(false);
const busy = ref(false);
const failed = ref(false);

async function remove(): Promise<void> {
  if (busy.value || !confirming.value) {
    return;
  }
  busy.value = true;
  failed.value = false;
  const success = await unlinkAllDevices(props.csrfToken);
  busy.value = false;
  if (success) {
    confirming.value = false;
    emit("removed");
  } else {
    failed.value = true;
  }
}
</script>
<template>
  <div class="my-4 space-y-2">
    <Button v-if="!confirming" type="button" variant="outline" @click="confirming = true; failed = false">Remove all devices</Button>
    <div v-else class="panel space-y-2">
      <p class="text-sm">Remove every device from your account, including devices on other pages? Your access will end and the devices can be paired again. Other accounts' devices, device registrations and local files are preserved.</p>
      <div class="flex flex-wrap gap-2">
        <Button data-test="confirm-unlink-all" type="button" variant="destructive" :disabled="busy" @click="remove">{{ busy ? "Removing…" : "Remove all from account" }}</Button>
        <Button data-test="cancel-unlink-all" type="button" variant="outline" :disabled="busy" @click="confirming = false">Cancel</Button>
      </div>
      <p v-if="failed" role="alert" class="text-sm text-destructive">Unable to remove all devices. Refresh and retry, or remove devices individually.</p>
    </div>
  </div>
</template>
