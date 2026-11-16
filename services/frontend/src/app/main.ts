import { createPinia } from "pinia";
import persistedstate from "pinia-plugin-persistedstate";
import { createApp } from "vue";
import App from "./App.vue";
import { router } from "./router.ts";
import "./styles.css";

const pinia = createPinia().use(persistedstate);
createApp(App).use(pinia).use(router).mount("#app");
