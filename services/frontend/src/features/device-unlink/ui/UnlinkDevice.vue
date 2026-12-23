<script setup lang="ts">
import { ref } from "vue";
import { AlertDialog, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle, AlertDialogTrigger } from "@/shared/ui/alert-dialog/index.ts";
import { Button } from "@/shared/ui/button/index.ts";
import { unlinkDevice } from "../api/unlink.ts";

const props = defineProps<{ deviceId: string; label: string; csrfToken: string }>();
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
  try {
    if (await unlinkDevice(props.deviceId, props.csrfToken)) {
      confirming.value = false;
      emit("removed");
    } else {
      failed.value = true;
    }
  } catch {
    failed.value = true;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <AlertDialog v-model:open="confirming">
    <AlertDialogTrigger as-child>
      <Button type="button" size="sm" variant="outline">Remove device</Button>
    </AlertDialogTrigger>
    <AlertDialogContent>
      <AlertDialogHeader>
        <AlertDialogTitle>Remove {{ label }}?</AlertDialogTitle>
        <AlertDialogDescription>This removes account access, not local files or the device identity.</AlertDialogDescription>
      </AlertDialogHeader>
    <p class="text-sm">Remove {{ label }} from your account? The device can be linked to another account after a fresh confirmation.</p>
    <AlertDialogFooter>
      <AlertDialogCancel :disabled="busy">Cancel</AlertDialogCancel>
      <Button type="button" size="sm" variant="destructive" :disabled="busy" @click="remove">{{ busy ? "Removing…" : "Remove from account" }}</Button>
    </AlertDialogFooter>
    <p v-if="failed" role="alert" class="mt-3 text-sm text-destructive">Unable to remove the device. Refresh and retry.</p>
    </AlertDialogContent>
  </AlertDialog>
</template>
