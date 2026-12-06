<script setup lang="ts">
import { Button } from "@/shared/ui/button/index.ts";
import { useBrowserAccount } from "../model/session.ts";

const account = useBrowserAccount();
</script>
<template>
  <div v-if="account.state.kind === 'authenticated'" class="account-menu">
    <span class="account-name" :title="account.state.displayName || 'Account'">{{ account.state.displayName || "Account" }}</span>
    <Button type="button" variant="ghost" size="sm" :disabled="account.busy" @click="account.switchAccount()">Switch account</Button>
    <Button type="button" variant="ghost" size="sm" :disabled="account.busy" @click="account.signOut()">Sign out</Button>
    <p v-if="account.logoutFailed" role="alert" class="text-sm text-destructive">Sign-out failed. Try again.</p>
  </div>
</template>
