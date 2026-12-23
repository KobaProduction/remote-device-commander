<script setup lang="ts">
import { onBeforeUnmount, onMounted, watch } from "vue";
import { RouterLink, RouterView, useRouter } from "vue-router";
import { useDeviceInventory } from "@/entities/device/index.ts";
import { AccountMenu, useBrowserAccount } from "@/features/auth-session/index.ts";
import { onUnauthorized } from "@/shared/api/index.ts";
import ThemeControl from "./ThemeControl.vue";

const account = useBrowserAccount();
const inventory = useDeviceInventory();
const router = useRouter();
const unsubscribeUnauthorized = onUnauthorized(() => account.expire());
function revalidateOnReturn(): void {
  if (document.visibilityState === "visible" && account.state.kind === "authenticated") {
    void account.refresh();
  }
}
onMounted(() => {
  void account.refresh();
  document.addEventListener("visibilitychange", revalidateOnReturn);
});
onBeforeUnmount(() => {
  document.removeEventListener("visibilitychange", revalidateOnReturn);
  unsubscribeUnauthorized();
});
watch(() => account.state.kind, (kind, previous) => {
  if (previous === "authenticated" && kind !== "authenticated") {
    inventory.clear();
    void router.replace("/");
  }
});
</script>
<template>
  <a href="#main" class="skip-link">Skip to content</a>
  <header class="app-header">
    <RouterLink to="/" class="brand"><img class="brand-mark" :src="'/logo.svg'" alt="" aria-hidden="true" width="44" height="44" /><span>Remote Device Commander</span></RouterLink>
    <nav aria-label="Main navigation"><RouterLink to="/devices">Devices</RouterLink></nav>
    <div class="header-actions"><ThemeControl /><AccountMenu /></div>
  </header>
  <main id="main" tabindex="-1"><RouterView :key="account.state.kind === 'authenticated' ? account.state.csrfToken : 'signed-out'" /></main>
  <footer><span>Remote Device Commander</span><a href="/downloads" class="underline">Download client</a></footer>
</template>
