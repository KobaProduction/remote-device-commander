<script setup lang="ts">
import { onMounted, ref } from "vue";
import { Button } from "@/shared/ui/button/index.ts";
import { endBrowserSession, readBrowserSession, type SessionResult } from "../api/session.ts";

const state = ref<SessionResult | { kind: "loading" }>({ kind: "loading" });
const busy = ref(false);
const logoutFailed = ref(false);

onMounted(async () => { state.value = await readBrowserSession(); });

function signIn(): void {
  globalThis.location.assign("/auth/login");
}

async function signOut(): Promise<void> {
  if (state.value.kind !== "authenticated" || busy.value) {
    return;
  }
  busy.value = true;
  const success = await endBrowserSession(state.value.csrfToken);
  if (success) {
    globalThis.location.replace("/devices");
    return;
  }
  logoutFailed.value = true;
  busy.value = false;
}
</script>

<template>
  <section class="mb-6 flex flex-wrap items-center gap-3" aria-label="Account access">
    <template v-if="state.kind === 'authenticated'">
      <p class="muted">{{ state.displayName || 'Authenticated account' }}</p>
      <Button type="button" size="sm" variant="outline" :disabled="busy" @click="signOut">Sign out</Button>
      <p v-if="logoutFailed" class="muted">Sign-out failed. Retry or refresh the page.</p>
    </template>
    <Button v-else-if="state.kind === 'unauthenticated'" type="button" size="sm" @click="signIn">Sign in</Button>
    <p v-else-if="state.kind === 'unconfigured'" class="muted">Browser sign-in is not configured.</p>
    <p v-else-if="state.kind === 'unavailable'" class="muted">Cannot verify your session right now.</p>
  </section>
</template>
