import { defineStore } from "pinia";
import { computed, ref } from "vue";
import { advanceAuthorizationEpoch } from "@/shared/api/index.ts";
import {
  endBrowserSession,
  readBrowserSession,
  type SessionResult,
} from "../api/session.ts";

export const useBrowserAccount = defineStore("rdc.account", () => {
  const state = ref<SessionResult | { kind: "loading" }>({ kind: "loading" });
  const busy = ref(false);
  const logoutFailed = ref(false);
  const expired = ref(false);
  const csrfToken = computed(() =>
    state.value.kind === "authenticated" ? state.value.csrfToken : null,
  );
  let pending: Promise<void> | null = null;
  let revision = 0;
  function applySessionResult(
    result: SessionResult,
    wasAuthenticated: boolean,
  ): void {
    if (wasAuthenticated && result.kind === "unauthenticated") {
      expire();
      return;
    }
    if (wasAuthenticated && result.kind !== "authenticated") {
      return;
    }
    if (result.kind === "authenticated") {
      if (
        state.value.kind !== "authenticated" ||
        state.value.csrfToken !== result.csrfToken
      ) {
        advanceAuthorizationEpoch();
      }
      expired.value = false;
    }
    state.value = result;
  }
  function refresh(): Promise<void> {
    if (pending) {
      return pending;
    }
    const wasAuthenticated = state.value.kind === "authenticated";
    if (!wasAuthenticated) {
      state.value = { kind: "loading" };
    }
    const currentRevision = revision;
    pending = readBrowserSession()
      .then((result) => {
        if (revision !== currentRevision) {
          return;
        }
        applySessionResult(result, wasAuthenticated);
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
      advanceAuthorizationEpoch();
      revision += 1;
      state.value = { kind: "unauthenticated" };
      globalThis.location.replace(destination);
      return;
    }
    logoutFailed.value = true;
    busy.value = false;
  }
  function expire(): void {
    if (state.value.kind === "unauthenticated") {
      return;
    }
    const hadSession = state.value.kind === "authenticated";
    revision += 1;
    advanceAuthorizationEpoch();
    state.value = { kind: "unauthenticated" };
    expired.value = hadSession;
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
    expired,
    expire,
    refresh,
    signOut,
    switchAccount,
  };
});
