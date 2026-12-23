<script setup lang="ts">
import type { DialogCloseProps } from "reka-ui"
import { DialogClose } from "reka-ui"

const props = withDefaults(defineProps<DialogCloseProps>(), { as: "button", asChild: false })
</script>

<template>
  <DialogClose v-bind="props">
    <slot />
  </DialogClose>
</template>
