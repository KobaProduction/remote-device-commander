import { spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import process from "node:process";
import { describe, expect, it } from "vitest";

describe("actual OpenAPI generation drift gate", () => {
  it("rejects a stale generated module", () => {
    const fixture = join(tmpdir(), `rdc-stale-schema-${randomUUID()}.d.ts`);
    try {
      writeFileSync(fixture, "// stale generated transport");
      const result = spawnSync(
        "bun",
        ["scripts/check-api.mjs", `--generated=${fixture}`],
        { cwd: process.cwd(), encoding: "utf8" },
      );
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain("Generated HTTP types are stale");
    } finally {
      rmSync(fixture, { force: true });
    }
  });
});
