<script setup lang="ts">
import { reactiveOmit } from "@vueuse/core"
import type { AlertDialogDescriptionProps } from "reka-ui"
import {
  AlertDialogDescription,
} from "reka-ui"
import type { HTMLAttributes } from "vue"
import { cn } from "@/shared/lib/style/index.ts"

const props = withDefaults(defineProps<AlertDialogDescriptionProps & { class?: HTMLAttributes["class"] }>(), { as: "div", asChild: false })

const delegatedProps = reactiveOmit(props, "class")
</script>

<template>
  <AlertDialogDescription
    v-bind="delegatedProps"
    :class="cn('text-sm text-muted-foreground', props.class)"
  >
    <slot />
  </AlertDialogDescription>
</template>
