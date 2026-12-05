<script setup lang="ts">
import { onMounted } from "vue";
import { RouterLink, RouterView } from "vue-router";
import { AccountMenu, useBrowserAccount } from "@/features/auth-session/index.ts";
import ThemeControl from "./ThemeControl.vue";

const account = useBrowserAccount();
onMounted(() => account.refresh());
</script>
<template>
  <a href="#main" class="skip-link">Skip to content</a>
  <header class="app-header">
    <RouterLink to="/" class="brand"><img class="brand-mark" :src="'/logo.svg'" alt="" aria-hidden="true" width="44" height="44" /><span>Remote Device Commander</span></RouterLink>
    <nav aria-label="Main navigation"><RouterLink to="/devices">Devices</RouterLink></nav>
    <div class="header-actions"><ThemeControl /><AccountMenu /></div>
  </header>
  <main id="main" tabindex="-1"><RouterView /></main>
  <footer><span>Remote Device Commander</span><a href="/downloads" class="underline">Download client</a></footer>
</template>
