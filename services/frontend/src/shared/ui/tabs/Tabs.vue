<script setup lang="ts">
import type { TabsRootEmits, TabsRootProps } from "reka-ui"
import { TabsRoot, useForwardPropsEmits } from "reka-ui"

const props = withDefaults(defineProps<TabsRootProps>(), { as: "div", asChild: false, unmountOnHide: true, orientation: "horizontal", dir: "ltr", activationMode: "automatic", defaultValue: "overview", modelValue: "overview" })
const emits = defineEmits<TabsRootEmits>()

const forwarded = useForwardPropsEmits(props, emits)
</script>

<template>
  <TabsRoot v-bind="forwarded">
    <slot />
  </TabsRoot>
</template>
