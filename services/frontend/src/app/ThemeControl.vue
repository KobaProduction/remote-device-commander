<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watchEffect } from "vue";
import { Button } from "@/shared/ui/button/index.ts";
import { usePreferences } from "./model/preferences.ts";

const preferences = usePreferences();
const media = globalThis.matchMedia("(prefers-color-scheme: dark)");
const systemDark = ref(media.matches);
const dark = computed(() => preferences.theme === "dark" || (preferences.theme === "system" && systemDark.value));
function sync(event: MediaQueryListEvent): void { systemDark.value = event.matches; }
onMounted(() => media.addEventListener("change", sync));
onBeforeUnmount(() => media.removeEventListener("change", sync));
watchEffect(() => { document.documentElement.classList.toggle("dark", dark.value); });
const themes = ["light", "dark", "system"] as const;
function cycle(): void {
  const next = themes[(themes.indexOf(preferences.theme) + 1) % themes.length];
  if (next) { preferences.setTheme(next); }
}
</script>
<template>
  <Button type="button" variant="ghost" size="icon" :aria-label="'Theme: ' + preferences.theme" :title="'Theme: ' + preferences.theme + ' — click to change'" @click="cycle">
    <svg v-if="preferences.theme === 'light'" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2v2m0 16v2M2 12h2m16 0h2M4.93 4.93l1.42 1.42m11.3 11.3 1.42 1.42m0-14.14-1.42 1.42M6.35 17.65l-1.42 1.42"/></svg>
    <svg v-else-if="preferences.theme === 'dark'" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" aria-hidden="true"><path d="M20.9 13.35A9 9 0 0 1 10.65 3.1a9 9 0 1 0 10.25 10.25Z"/></svg>
    <svg v-else viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true"><rect x="3" y="4" width="18" height="13" rx="2"/><path d="M8 21h8m-4-4v4"/></svg>
  </Button>
</template>
