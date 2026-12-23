<script setup lang="ts">
import { reactiveOmit } from "@vueuse/core"
import type { AlertDialogCancelProps } from "reka-ui"
import { AlertDialogCancel } from "reka-ui"
import type { HTMLAttributes } from "vue"
import { cn } from "@/shared/lib/style/index.ts"
import { buttonVariants } from "@/shared/ui/button/index.ts"

const props = withDefaults(defineProps<AlertDialogCancelProps & { class?: HTMLAttributes["class"] }>(), { as: "button", asChild: false })

const delegatedProps = reactiveOmit(props, "class")
</script>

<template>
  <AlertDialogCancel
    v-bind="delegatedProps"
    :class="cn(
      buttonVariants({ variant: 'outline' }),
      'mt-2 sm:mt-0',
      props.class,
    )"
  >
    <slot />
  </AlertDialogCancel>
</template>
