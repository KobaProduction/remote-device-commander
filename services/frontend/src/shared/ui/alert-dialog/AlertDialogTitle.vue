<script setup lang="ts">
import { reactiveOmit } from "@vueuse/core"
import type { AlertDialogTitleProps } from "reka-ui"
import { AlertDialogTitle } from "reka-ui"
import type { HTMLAttributes } from "vue"
import { cn } from "@/shared/lib/style/index.ts"

const props = withDefaults(defineProps<AlertDialogTitleProps & { class?: HTMLAttributes["class"] }>(), { as: "div", asChild: false })

const delegatedProps = reactiveOmit(props, "class")
</script>

<template>
  <AlertDialogTitle
    v-bind="delegatedProps"
    :class="cn('text-lg font-semibold', props.class)"
  >
    <slot />
  </AlertDialogTitle>
</template>
