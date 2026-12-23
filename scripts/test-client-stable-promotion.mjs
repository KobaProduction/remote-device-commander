import assert from 'node:assert/strict';
import { test } from 'node:test';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, readFileSync, chmodSync, copyFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve, delimiter } from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';

const SCRIPT = resolve(import.meta.dirname, 'resolve-client-stable-version.sh');
function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'rdc-stable-admit-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  // Git exports repository-local variables to push hooks. Fixtures must not
  // inherit them or their commands can mutate the repository being pushed.
  const fixtureEnv = { ...process.env };
  for (const key of Object.keys(fixtureEnv)) {
    if (/^GIT_(DIR|WORK_TREE|INDEX_FILE|COMMON_DIR|OBJECT_DIRECTORY|ALTERNATE_OBJECT_DIRECTORIES|PREFIX)$/.test(key)) {
      delete fixtureEnv[key];
    }
  }
  const git = (...args) => execFileSync('git', args, { cwd: root, env: fixtureEnv, encoding: 'utf8' }).trim();
  git('init', '-q');
  git('config', 'user.name', 'Test');
  git('config', 'user.email', 'test@example.invalid');
  writeFileSync(join(root, 'source'), 'tested tree');
  git('add', 'source');
  git('commit', '-qm', 'candidate');
  const candidate = git('rev-parse', 'HEAD');
  git('remote', 'add', 'origin', root);
  git('commit', '--allow-empty', '-qm', 'merge with same tree');
  const head = git('rev-parse', 'HEAD');
  mkdirSync(join(root, 'scripts'));
  copyFileSync(resolve(import.meta.dirname, 'client-release.mjs'), join(root, 'scripts/client-release.mjs'));
  const bin = join(root, 'bin');
  mkdirSync(bin);
  const gh = join(bin, 'gh');
  writeFileSync(gh, `#!/usr/bin/env bash
set -euo pipefail
if [[ "$1 $2" == 'release download' ]]; then
  printf 'nightly-%s-%s\\n42\\n' "$MOCK_VERSION" "${'${MOCK_CANDIDATE:0:12}'}" > "${'${@: -1}'}/latest.txt"
elif [[ "$1 $2" == 'release list' ]]; then
  echo v0.1.25
elif [[ "$1" == api && "$2" == *'/branches/stable' ]]; then
  echo "$MOCK_PROTECTED"
elif [[ "$1" == api && "$2" == *'/git/ref/tags/nightly' ]]; then
  echo "$MOCK_CANDIDATE"
elif [[ "$1" == api && "$2" == --paginate ]]; then
  echo 123
else
  exit 3
fi
`);
  chmodSync(gh, 0o700);
  const output = join(root, 'output');
  function run(overrides = {}) {
    writeFileSync(output, '');
    const env = { ...fixtureEnv, PATH: bin + delimiter + fixtureEnv.PATH,
      GITHUB_REF: 'refs/heads/stable', GITHUB_EVENT_NAME: 'push',
      GITHUB_REPOSITORY: 'KobaProduction/remote-device-commander',
      GITHUB_SHA: head, GITHUB_OUTPUT: output, MOCK_CANDIDATE: candidate,
      MOCK_VERSION: '0.1.42', MOCK_PROTECTED: 'true', ...overrides };
    const result = spawnSync('bash', [SCRIPT], { cwd: root, env, encoding: 'utf8', timeout: 10000 });
    return { result, output: readFileSync(output, 'utf8') };
  }
  return { root, git, run };
}

test('protected Stable promotion preserves numeric Nightly version for an identical tree', t => {
  const f = fixture(t);
  const { result, output } = f.run();
  assert.equal(result.status, 0, result.stderr);
  assert.equal(output, 'version=0.1.42\n');
});
test('unprotected Stable cannot publish', t => {
  const f = fixture(t);
  const { result, output } = f.run({ MOCK_PROTECTED: 'false' });
  assert.notEqual(result.status, 0);
  assert.equal(output, '');
});
test('Stable refuses an untested tree', t => {
  const f = fixture(t);
  writeFileSync(join(f.root, 'source'), 'different tree');
  f.git('add', 'source');
  f.git('commit', '-qm', 'change contents');
  const { result, output } = f.run({ GITHUB_SHA: f.git('rev-parse', 'HEAD') });
  assert.notEqual(result.status, 0);
  assert.equal(output, '');
});
test('Stable refuses a non-advancing version', t => {
  const f = fixture(t);
  const { result, output } = f.run({ MOCK_VERSION: '0.1.24' });
  assert.notEqual(result.status, 0);
  assert.equal(output, '');
});
