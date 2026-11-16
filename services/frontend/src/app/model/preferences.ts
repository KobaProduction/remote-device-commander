import { defineStore } from "pinia";

type Theme = "system" | "light" | "dark";
type Density = "comfortable" | "compact";

function deserializePreferences(value: string): Record<string, unknown> {
  try {
    const parsed: unknown = JSON.parse(value);
    if (
      typeof parsed !== "object" ||
      parsed === null ||
      !("version" in parsed) ||
      parsed.version !== 1
    ) {
      return {};
    }
    return {
      version: 1,
      theme:
        "theme" in parsed &&
        (parsed.theme === "light" || parsed.theme === "dark")
          ? parsed.theme
          : "system",
      density:
        "density" in parsed && parsed.density === "compact"
          ? "compact"
          : "comfortable",
    };
  } catch {
    return {};
  }
}

export const usePreferences = defineStore("rdc.preferences", {
  state: () => ({
    version: 1,
    theme: "system" as Theme,
    density: "comfortable" as Density,
    notice: "",
  }),
  actions: {
    setTheme(theme: Theme): void {
      this.theme = theme;
    },
    setDensity(density: Density): void {
      this.density = density;
    },
    reset(): void {
      this.$reset();
    },
  },
  persist: {
    pick: ["version", "theme", "density"],
    serializer: {
      serialize: JSON.stringify,
      deserialize: deserializePreferences,
    },
  },
});
