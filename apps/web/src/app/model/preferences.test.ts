import { createPinia, setActivePinia } from "pinia";
import persistedstate from "pinia-plugin-persistedstate";
import { beforeEach, describe, expect, it } from "vitest";
import { createApp, nextTick } from "vue";
import { usePreferences } from "./preferences.ts";

function install(): ReturnType<typeof usePreferences> {
  const pinia = createPinia().use(persistedstate);
  createApp({}).use(pinia);
  setActivePinia(pinia);
  return usePreferences();
}

describe("safe application preferences", () => {
  beforeEach(() => {
    localStorage.clear();
  });
  it("runs real actions and persists only picked preferences", async () => {
    const store = install();
    store.setTheme("dark");
    store.setDensity("compact");
    store.notice = "ephemeral";
    await nextTick();
    expect(store.theme).toBe("dark");
    expect(JSON.parse(localStorage.getItem("rdc.preferences") ?? "{}")).toEqual(
      { version: 1, theme: "dark", density: "compact" },
    );
  });
  it("validates hydration and discards unrecognized and sensitive fields", () => {
    localStorage.setItem(
      "rdc.preferences",
      JSON.stringify({
        version: 1,
        theme: "injected",
        density: "compact",
        token: "secret",
        notice: "old",
      }),
    );
    const store = install();
    expect(store.theme).toBe("system");
    expect(store.density).toBe("compact");
    expect(store.notice).toBe("");
    expect(Object.hasOwn(store.$state, "token")).toBe(false);
  });
  it("recovers from corrupt and unsupported-version storage", () => {
    localStorage.setItem("rdc.preferences", "{");
    expect(install().theme).toBe("system");
    localStorage.setItem(
      "rdc.preferences",
      JSON.stringify({ version: 999, theme: "dark" }),
    );
    expect(install().theme).toBe("system");
  });
  it("resets preferences explicitly", () => {
    const store = install();
    store.setTheme("dark");
    store.reset();
    expect(store.theme).toBe("system");
  });
});
