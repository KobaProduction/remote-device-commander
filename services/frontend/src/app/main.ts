import { createPinia } from "pinia";
import persistedstate from "pinia-plugin-persistedstate";
import { createApp } from "vue";
import {
  capturePairingLink,
  pairingLocator,
} from "@/features/device-pairing/index.ts";
import App from "./App.vue";
import { router } from "./router.ts";
import "./styles.css";

// Capture the fragment before Vue Router or the auth-driven RouterView can
// normalize navigation. Never send the credential through an HTTP URL.
if (
  globalThis.location.pathname === "/devices" ||
  globalThis.location.pathname === "/"
) {
  const id = pairingLocator(
    new URLSearchParams(globalThis.location.search).get("pairing"),
  );
  if (globalThis.location.hash.startsWith("#confirm=")) {
    capturePairingLink(id);
  }
}

const pinia = createPinia().use(persistedstate);
createApp(App).use(pinia).use(router).mount("#app");
