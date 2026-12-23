import { fileURLToPath, URL } from "node:url";
import tailwindcss from "@tailwindcss/vite";
import vue from "@vitejs/plugin-vue";
import { defineConfig } from "vitest/config";

const managementProxy = {
  target: process.env.RDC_LOCAL_UI_BACKEND ?? "http://127.0.0.1:9030",
  changeOrigin: false,
};

export default defineConfig({
  plugins: [vue(), tailwindcss()],
  resolve: { alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) } },
  server: {
    proxy: { "/api": managementProxy, "/auth": managementProxy },
  },
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts", "quality/**/*.test.ts"],
    clearMocks: true,
  },
});
