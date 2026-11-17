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
    // OIDC login/logout is a security-critical action boundary even with one page consumer.
    files: ["./src/features/auth-session", "./src/features/auth-session/**"],
    rules: { "fsd/insignificant-slice": "off" },
  },
]);
