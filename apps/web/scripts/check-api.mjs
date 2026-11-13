import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const webRoot = fileURLToPath(new URL("../", import.meta.url));
const root = fileURLToPath(new URL("../../../", import.meta.url));
const generation = spawnSync(
  process.execPath,
  ["run", "openapi-typescript", "../../contracts/http/openapi.json"],
  { cwd: webRoot, encoding: "utf8" },
);
if (generation.status !== 0) {
  throw new Error(`OpenAPI type generation failed: ${generation.stderr}`);
}
const formatting = spawnSync(
  process.execPath,
  [
    "run",
    "biome",
    "format",
    "--stdin-file-path=apps/web/src/shared/api/generated/schema.d.ts",
  ],
  { cwd: root, input: generation.stdout, encoding: "utf8" },
);
if (formatting.status !== 0) {
  throw new Error(`Generated type formatting failed: ${formatting.stderr}`);
}
if (process.argv.includes("--print")) {
  process.stdout.write(formatting.stdout);
} else {
  const alternate = process.argv
    .find((argument) => argument.startsWith("--generated="))
    ?.slice("--generated=".length);
  const generatedPath = alternate
    ? resolve(alternate)
    : resolve(webRoot, "src/shared/api/generated/schema.d.ts");
  const current = readFileSync(generatedPath, "utf8").replaceAll("\r\n", "\n");
  if (current !== formatting.stdout.replaceAll("\r\n", "\n")) {
    throw new Error(
      "Generated HTTP types are stale; regenerate from the server OpenAPI artifact",
    );
  }
}
