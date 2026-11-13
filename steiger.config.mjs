import fsd from "@feature-sliced/steiger-plugin";
import { defineConfig } from "steiger";

export default defineConfig([
  ...fsd.configs.recommended,
  {
    // The accepted first inventory boundary owns a stable device entity with one route consumer.
    files: [
      "./apps/web/src/entities/device",
      "./apps/web/src/entities/device/**",
    ],
    rules: { "fsd/insignificant-slice": "off" },
  },
]);
