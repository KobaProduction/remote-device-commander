import { defineStore } from "pinia";
import { computed, ref } from "vue";
import {
  endBrowserSession,
  readBrowserSession,
  type SessionResult,
} from "../api/session.ts";

export const useBrowserAccount = defineStore("rdc.account", () => {
  const state = ref<SessionResult | { kind: "loading" }>({ kind: "loading" });
  const busy = ref(false);
  const logoutFailed = ref(false);
  const csrfToken = computed(() =>
    state.value.kind === "authenticated" ? state.value.csrfToken : null,
  );
  let pending: Promise<void> | null = null;
  function refresh(): Promise<void> {
    if (pending) {
      return pending;
    }
    state.value = { kind: "loading" };
    pending = readBrowserSession()
      .then((result) => {
        state.value = result;
      })
      .finally(() => {
        pending = null;
      });
    return pending;
  }
  async function leave(destination: "/" | "/auth/login"): Promise<void> {
    const csrf = csrfToken.value;
    if (!csrf || busy.value) {
      return;
    }
    busy.value = true;
    logoutFailed.value = false;
    if (await endBrowserSession(csrf)) {
      state.value = { kind: "unauthenticated" };
      globalThis.location.replace(destination);
      return;
    }
    logoutFailed.value = true;
    busy.value = false;
  }
  function signOut(): Promise<void> {
    return leave("/");
  }
  function switchAccount(): Promise<void> {
    return leave("/auth/login");
  }
  return {
    state,
    csrfToken,
    busy,
    logoutFailed,
    refresh,
    signOut,
    switchAccount,
  };
});
