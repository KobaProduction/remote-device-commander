import { createRouter, createWebHistory } from "vue-router";
import { DevicesPage } from "@/pages/devices/index.ts";

export const router = createRouter({
  history: createWebHistory(),
  routes: [
    {
      path: "/",
      alias: "/devices",
      name: "devices",
      component: DevicesPage,
      props: (route) => ({
        loginError: route.query.auth_error,
        pairing: route.query.pairing,
      }),
    },
    { path: "/:pathMatch(.*)*", redirect: "/" },
  ],
});
