import fsd from "@feature-sliced/steiger-plugin";
import { defineConfig } from "steiger";

export default defineConfig([
  ...fsd.configs.recommended,
  {
    // The accepted first inventory boundary owns a stable device entity with one route consumer.
    files: ["./src/entities/device", "./src/entities/device/**"],
    rules: { "fsd/insignificant-slice": "off" },
  },
  {
    // Keep independently tested authentication, pairing, unlink and account-history features
    // separate from the inventory page even while it is their only route consumer.
    files: [
      "./src/features/agent-guidance",
      "./src/features/agent-guidance/**",
      "./src/features/activity-history",
      "./src/features/activity-history/**",
      "./src/features/auth-session",
      "./src/features/auth-session/**",
      "./src/features/device-pairing",
      "./src/features/device-pairing/**",
      "./src/features/device-unlink",
      "./src/features/device-unlink/**",
    ],
    rules: { "fsd/insignificant-slice": "off" },
  },
]);
