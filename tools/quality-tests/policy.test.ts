import { expect, it } from "bun:test";
import { spawnSync } from "node:child_process";
import process from "node:process";

function tool(name: string, args: string[]) {
  const result = spawnSync(process.execPath, ["run", name, ...args], {
    cwd: process.cwd(),
    encoding: "utf8",
  });
  if (result.error) {
    throw result.error;
  }
  return { status: result.status, output: result.stdout + result.stderr };
}

it("Biome denies explicit any", () => {
  const result = tool("biome", [
    "lint",
    "--error-on-warnings",
    "--config-path=tools/quality-fixtures/biome/biome.json",
    "tools/quality-fixtures/biome/explicit-any.ts",
  ]);
  expect(result.status).not.toBe(0);
  expect(result.output).toContain("noExplicitAny");
});

it("Biome denies cognitive complexity greater than 15", () => {
  const result = tool("biome", [
    "lint",
    "--error-on-warnings",
    "--config-path=tools/quality-fixtures/biome/biome.json",
    "tools/quality-fixtures/biome/complexity.ts",
  ]);
  expect(result.status).not.toBe(0);
  expect(result.output).toContain("noExcessiveCognitiveComplexity");
});

it("FSD denies importing an upper layer from shared", () => {
  const result = tool("steiger", [
    "--fail-on-warnings",
    "--config",
    "steiger.config.mjs",
    "tools/quality-fixtures/fsd",
  ]);
  expect(result.status).not.toBe(0);
  expect(result.output).toContain("fsd/forbidden-imports");
});
