<script setup lang="ts">
import { Check, CircleSlash, Files, Network, Terminal } from "lucide-vue-next";

defineProps<{
  capabilities: {
    terminal: boolean;
    files: boolean;
    proxy: boolean;
  };
}>();
</script>

<template>
  <fieldset class="grid grid-cols-3 gap-1.5">
    <legend class="sr-only">Device capabilities</legend>
    <div v-for="item in [
      { name: 'Terminal', supported: capabilities.terminal, icon: Terminal },
      { name: 'Files', supported: capabilities.files, icon: Files },
      { name: 'HTTP proxy', supported: capabilities.proxy, icon: Network },
    ]" :key="item.name" class="flex min-w-0 items-center gap-1.5 rounded-md bg-muted/40 px-2 py-1.5 text-left">
      <component :is="item.icon" class="size-4 shrink-0 text-foreground" aria-hidden="true" />
      <div class="min-w-0">
        <p class="text-xs font-medium">{{ item.name }}</p>
        <span class="inline-flex items-center gap-0.5 text-[11px]" :class="item.supported ? 'text-foreground' : 'text-muted-foreground'">
        <Check v-if="item.supported" class="size-3" aria-hidden="true" />
        <CircleSlash v-else class="size-3.5" aria-hidden="true" />
          {{ item.supported ? "Supported" : "Unavailable" }}
        </span>
      </div>
    </div>
  </fieldset>
</template>
