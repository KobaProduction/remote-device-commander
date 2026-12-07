import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { cargoDebugDirectories, mcpSmokeBinary } from './live-fixture.mjs';

test('native Cargo target resolution preserves workspace configuration and explicit overrides', () => {
  const root = mkdtempSync(join(tmpdir(), 'rdc-cargo-artifacts-'));
  const env = { ...process.env };
  for (const key of ['CARGO_TARGET_DIR', 'CARGO_BUILD_TARGET_DIR', 'CARGO_BUILD_BUILD_DIR', 'CARGO_BUILD_TARGET']) {
    delete env[key];
  }
  try {
    for (const name of ['client', 'server']) {
      const workspace = join(root, name);
      mkdirSync(join(workspace, 'src'), { recursive: true });
      mkdirSync(join(workspace, '.cargo'));
      writeFileSync(join(workspace, 'Cargo.toml'), `[package]\nname = "${name}"\nversion = "0.1.0"\nedition = "2024"\n`);
      writeFileSync(join(workspace, 'Cargo.lock'), `version = 4\n[[package]]\nname = "${name}"\nversion = "0.1.0"\n`);
      writeFileSync(join(workspace, 'src/main.rs'), 'fn main() {}\n');
      const configured = join(workspace, 'configured-artifacts');
      writeFileSync(join(workspace, '.cargo/config.toml'), `[build]\ntarget-dir = ${JSON.stringify(configured)}\n`);
      assert.equal(cargoDebugDirectories(workspace, env).target, join(configured, 'debug'));
      const override = join(root, 'explicit-artifacts');
      assert.equal(cargoDebugDirectories(workspace, { ...env, CARGO_TARGET_DIR: override }).target, join(override, 'debug'));
      assert.equal(cargoDebugDirectories(workspace, { ...env, CARGO_TARGET_DIR: override, CARGO_BUILD_TARGET: 'x86_64-unknown-linux-gnu' }).target, join(override, 'x86_64-unknown-linux-gnu', 'debug'));
      const intermediate = join(workspace, 'intermediate');
      const splitEnv = { ...env, CARGO_TARGET_DIR: override, CARGO_BUILD_BUILD_DIR: intermediate };
      const dirs = cargoDebugDirectories(workspace, splitEnv);
      assert.deepEqual(dirs, { target: join(override, 'debug'), build: join(intermediate, 'debug') });
      const testBinary = join(dirs.build, 'deps', 'mcp_smoke-a123');
      mkdirSync(join(dirs.build, 'deps'), { recursive: true });
      writeFileSync(testBinary, 'fixture');
      assert.equal(mcpSmokeBinary(workspace, splitEnv), testBinary);
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
