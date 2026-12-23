<script setup lang="ts">
import { computed, onMounted } from "vue";
import { Button } from "@/shared/ui/button/index.ts";
import { useBrowserAccount } from "../model/session.ts";

const props = defineProps<{ loginError?: unknown; pairingId?: string | null }>();
const account = useBrowserAccount();
const state = computed(() => account.state);

const failureText = computed(() => {
  switch (props.loginError) {
    case "failed": return "Your sign-in could not be verified. Start a new sign-in to try again.";
    case "cancelled": return "Sign-in was cancelled. You can start again when you are ready.";
    case "unavailable": return "The identity service could not complete sign-in. Try again.";
    case "busy": return "Too many sign-in attempts. Try again shortly.";
    case "unconfigured": return "Browser sign-in is not configured on this server.";
    default: return null;
  }
});

function refreshSession(): Promise<void> { return account.refresh(); }
onMounted(() => { if (account.state.kind === "loading") { return refreshSession(); } });

function signIn(): void {
  const destination = props.pairingId ? `/auth/login?pairing=${encodeURIComponent(props.pairingId)}` : "/auth/login";
  globalThis.location.assign(destination);
}

</script>

<template>
  <section v-if="state.kind !== 'authenticated'" class="panel mx-auto mb-6 max-w-lg text-center" aria-labelledby="account-heading">
    <img class="brand-mark mx-auto mb-4" :src="'/logo.svg'" alt="" aria-hidden="true" width="44" height="44" />
    <p class="eyebrow">Account access</p>
    <h2 id="account-heading" class="mt-2">Sign in to Remote Device Commander</h2>
    <p class="muted text-sm">Choose an account at your identity provider to access your authorized devices. Your credentials stay with your identity provider.</p>
    <p v-if="account.expired" role="alert" class="my-4 text-sm text-destructive">Your session has expired. Sign in again.</p>
    <div v-if="failureText && state.kind !== 'unconfigured'" role="alert" class="my-4 rounded-md border border-border bg-background p-3 text-left text-sm">
      <p class="font-semibold text-destructive">Sign-in could not be completed</p>
      <p class="muted">{{ failureText }}</p>
    </div>
    <p v-if="state.kind === 'loading'" role="status" class="mt-4 text-sm muted">Checking your session…</p>
    <Button v-else-if="state.kind === 'unauthenticated'" type="button" class="mt-4 w-full sm:w-auto" @click="signIn">{{ failureText ? 'Try again' : 'Sign in' }}</Button>
    <p v-else-if="state.kind === 'unconfigured'" class="mt-4 text-sm muted">Browser sign-in is not configured. Contact your administrator.</p>
    <template v-else>
      <p role="status" class="mt-4 text-sm muted">Unable to check your session right now.</p>
      <Button type="button" variant="outline" class="mt-3 w-full sm:w-auto" @click="refreshSession">Check again</Button>
    </template>
  </section>
</template>
