import assert from 'node:assert/strict';
import { test } from 'node:test';
import { mkdtempSync, mkdirSync, chmodSync, rmSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve, delimiter } from 'node:path';
import { spawnSync } from 'node:child_process';
import { prepareRelease, writeChecksums } from './client-release.mjs';
import { COMMIT, FINGERPRINT, read, json, put, signedFixture } from './client-release-fixtures.mjs';

const ROOT = resolve(import.meta.dirname, '..');
function remoteFixture(t, root, channel) {
  const bin = join(root, channel + '-bin'), remote = join(root, channel + '-remote'), assets = join(remote, 'assets');
  for (const dir of [bin, remote, assets]) mkdirSync(dir);
  const gh = join(bin, 'gh');
  put(gh, '#!/bin/sh\nexec "$RDC_FIXTURE_NODE" "$RDC_FIXTURE_GH" "$@"\n'); chmodSync(gh, 0o700);
  const env = { ...process.env, PATH: bin + delimiter + process.env.PATH,
    RDC_FIXTURE_REMOTE: remote, RDC_FIXTURE_NODE: process.execPath,
    RDC_FIXTURE_GH: join(ROOT, 'scripts/client-publication-fixture.mjs'), RDC_FIXTURE_CHANNEL: channel,
    GITHUB_REF: channel === 'nightly' ? 'refs/heads/main' : 'refs/heads/stable', GITHUB_EVENT_NAME: 'push',
    GITHUB_REPOSITORY: 'KobaProduction/remote-device-commander' };
  const release = join(remote, 'release.json'), tag = join(remote, 'tag');
  return { env, assets, release, tag };
}
function nightlyFixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'rdc-nightly-publish-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const remote = remoteFixture(t, root, 'nightly');
  function publish(number, commit, failUpload = false, event = 'push') {
    const version = '0.1.' + number + '+' + commit.slice(0, 12);
    const prefix = 'nightly-' + version.replace('+', '-'), source = join(root, prefix);
    if (!existsSync(source)) {
      mkdirSync(source);
      put(join(source, prefix + '-catalog.json'), JSON.stringify({ channel: 'nightly', version, commit }));
      put(join(source, prefix + '-remote-device-commander'), commit); writeChecksums(source, prefix + '-SHA256SUMS');
    }
    const env = { ...remote.env, GITHUB_SHA: commit, GITHUB_EVENT_NAME: event };
    if (failUpload) env.RDC_FIXTURE_UPLOAD_FAILURE = '-remote-device-commander';
    const result = spawnSync('bash', [join(ROOT, 'scripts/publish-client-nightly.sh'), source, String(number)],
      { cwd: root, env, encoding: 'utf8', timeout: 30000 });
    return { result, prefix };
  }
  return { ...remote, publish };
}
function pass(result) { assert.equal(result.status, 0, result.stderr); }
function fail(result) { assert.notEqual(result.status, 0, result.stderr); }
test('nightly creation, update, retention, retry and stale build', t => {
  const f = nightlyFixture(t);
  const one = f.publish(1, 'a'.repeat(40)); pass(one.result);
  assert.equal(read(join(f.assets, 'latest.txt')), one.prefix + '\n1\n'); assert.equal(json(f.release).isDraft, false);
  const two = f.publish(2, 'b'.repeat(40)); pass(two.result);
  assert.ok(existsSync(join(f.assets, one.prefix + '-remote-device-commander')));
  const three = f.publish(3, 'c'.repeat(40)); pass(three.result);
  assert.ok(!existsSync(join(f.assets, one.prefix + '-remote-device-commander')));
  assert.ok(existsSync(join(f.assets, two.prefix + '-remote-device-commander')));
  pass(f.publish(3, 'c'.repeat(40)).result); pass(f.publish(2, 'b'.repeat(40)).result);
  assert.equal(read(join(f.assets, 'latest.txt')), three.prefix + '\n3\n');
  assert.equal(read(f.tag), 'c'.repeat(40));
});
test('failed upload leaves successful pointer unchanged', t => {
  const f = nightlyFixture(t), first = f.publish(1, COMMIT); pass(first.result);
  fail(f.publish(2, 'b'.repeat(40), true).result);
  assert.equal(read(join(f.assets, 'latest.txt')), first.prefix + '\n1\n');
  assert.equal(read(f.tag), COMMIT);
});
test('manual candidate cannot publish nightly', t => {
  const f = nightlyFixture(t); fail(f.publish(1, COMMIT, false, 'workflow_dispatch').result);
  assert.ok(!existsSync(f.release));
});
function stableFixture(t) {
  const f = signedFixture(t);
  prepareRelease(f.candidate, f.signed, f.output, COMMIT, FINGERPRINT, '0.1.0');
  const remote = remoteFixture(t, f.root, 'stable');
  function publish(event = 'push') {
    return spawnSync('bash', [join(ROOT, 'scripts/publish-client-stable.sh'), f.output, '0.1.0'],
      { env: { ...remote.env, GITHUB_SHA: COMMIT, GITHUB_EVENT_NAME: event }, encoding: 'utf8', timeout: 30000 });
  }
  return { ...remote, publish };
}
test('stable branch publish and immutable tags/releases', t => {
  const f = stableFixture(t); pass(f.publish());
  const state = read(f.release); assert.equal(JSON.parse(state).isDraft, false); assert.equal(read(f.tag), COMMIT);
  fail(f.publish()); assert.equal(read(f.release), state);
});
test('manual dispatch cannot publish Stable', t => {
  const f = stableFixture(t); fail(f.publish('workflow_dispatch')); assert.ok(!existsSync(f.release));
});
test('existing tag blocks Stable', t => {
  const f = stableFixture(t); put(f.tag, 'b'.repeat(40)); fail(f.publish());
  assert.ok(!existsSync(f.release)); assert.equal(read(f.tag), 'b'.repeat(40));
});
