<script setup lang="ts">
import { computed, watchEffect } from "vue";
import { RouterLink, RouterView } from "vue-router";
import { Button } from "@/shared/ui/button/index.ts";
import { usePreferences } from "./model/preferences.ts";

const preferences = usePreferences();
const dark = computed(() => preferences.theme === "dark" || (preferences.theme === "system" && globalThis.matchMedia("(prefers-color-scheme: dark)").matches));
watchEffect(() => { document.documentElement.classList.toggle("dark", dark.value); });
function toggleTheme(): void {
  preferences.setTheme(dark.value ? "light" : "dark");
}
</script>

<template>
  <a href="#main" class="skip-link">Skip to content</a>
  <header class="app-header">
    <RouterLink to="/devices" class="brand"><img class="brand-mark" :src="'/logo.svg'" alt="" aria-hidden="true" width="44" height="44" /><span>Remote Device Commander<small>Operator console</small></span></RouterLink>
    <nav aria-label="Main navigation"><RouterLink to="/devices">Devices</RouterLink></nav>
    <Button variant="outline" size="sm" type="button" @click="toggleTheme">{{ dark ? 'Light theme' : 'Dark theme' }}</Button>
  </header>
  <main id="main" tabindex="-1"><RouterView /></main>
  <footer>Remote execution requires an approved device, live connection and server authorization. <a href="/downloads" class="underline">Download RDC Client</a></footer>
</template>
