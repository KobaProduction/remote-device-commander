import assert from 'node:assert/strict';
import { test } from 'node:test';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, readdirSync, rmSync, chmodSync, symlinkSync, lstatSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { spawnSync, execFileSync } from 'node:child_process';
import { digest } from './client-release.mjs';
import { COMMIT, PREFIX, read, put } from './client-release-fixtures.mjs';

const ROOT = resolve(import.meta.dirname, '..');
const STABLE = 'stable-0.1.0-' + COMMIT.slice(0, 12);
const X64 = 'x86_64-unknown-linux-musl', ARM64 = 'aarch64-unknown-linux-musl', ARM7 = 'armv7-unknown-linux-musleabihf';

function executable(path, text) { put(path, text); chmodSync(path, 0o700); }
function launcherFixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'rdc-launcher-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const bin = join(root, 'bin'), assets = join(root, 'assets'), work = join(root, 'work'), tmp = join(root, 'tmp');
  for (const dir of [bin, assets, work, tmp]) mkdirSync(dir);
  const log = join(root, 'invocations'), requests = join(root, 'requests');
  const env = { ...process.env, TMPDIR: tmp, PATH: bin, RDC_FIXTURE_ASSETS: assets,
    RDC_FIXTURE_LOG: log, RDC_FIXTURE_REQUESTS: requests, RDC_FIXTURE_UID: '1000', RDC_FIXTURE_ARCH: 'x86_64' };
  for (const tool of ['sh','grep','sed','awk','wc','tr','mktemp','rm','cp','chmod','mv','sha256sum','cat','date']) {
    symlinkSync(execFileSync('sh', ['-c', 'command -v "$1"', 'sh', tool], { encoding: 'utf8' }).trim(), join(bin, tool));
  }
  executable(join(bin, 'uname'), '#!/bin/sh\ncase "$1" in -s) echo Linux;; -m) echo "$RDC_FIXTURE_ARCH";; esac\n');
  executable(join(bin, 'id'), '#!/bin/sh\nprintf "%s\\n" "$RDC_FIXTURE_UID"\n');
  executable(join(bin, 'curl'), [
    '#!/bin/sh', 'set -eu', 'revalidate=false', 'while [ "$#" -gt 0 ]; do', '  case "$1" in',
    '    -H) [ "$2" = "Cache-Control: no-cache" ] && revalidate=true; shift 2 ;;',
    '    -o) out=$2; shift 2 ;;',
    '    https://github.com/KobaProduction/remote-device-commander/releases/*) url=$1; shift ;;',
    '    *) shift ;;', '  esac', 'done',
    'printf "%s\\n" "$url" >> "$RDC_FIXTURE_REQUESTS"',
    'case "$url" in',
    '  */latest/download/latest.txt\\?rdc_refresh=*) name=stable-pointer ;;',
    '  */download/nightly/latest.txt\\?rdc_refresh=*) name=nightly-pointer ;;',
    '  */download/nightly/nightly-*) name=${url##*/} ;;',
    '  */download/v0.1.0/stable-*) name=${url##*/} ;;',
    '  *) exit 22 ;;', 'esac',
    'case "$name" in', '  *-pointer) [ "$revalidate" = true ] ;;', '  *) [ "$revalidate" = false ] ;;', 'esac',
    'cp "$RDC_FIXTURE_ASSETS/$name" "$out"', '',
  ].join('\n'));
  put(join(assets, 'nightly-pointer'), PREFIX + '\n1\n');
  put(join(assets, 'stable-pointer'), STABLE + '\n');
  function asset(target, channel = 'nightly', suffix = '') {
    const prefix = channel === 'nightly' ? PREFIX : STABLE;
    const name = prefix + '-remote-device-commander-' + target + suffix, path = join(assets, name);
    executable(path, '#!/bin/sh\nset -eu\nif [ "$1" = --self-check ]; then exit 0; fi\nprintf "%s\\n" "portable" "$*" >> "$RDC_FIXTURE_LOG"\n');
    put(join(assets, prefix + '-SHA256SUMS'), digest(path) + '  ' + name + '\n');
    return path;
  }
  function manager(name) {
    executable(join(bin, name), '#!/bin/sh\nset -eu\nprintf "%s\\n" "$0" "$*" >> "$RDC_FIXTURE_LOG"\n');
  }
  function launch(args = [], arch = 'x86_64', rootUser = false) {
    return spawnSync('sh', [join(ROOT, 'services/frontend/public/scripts/connect.sh'), ...args], {
      cwd: work, env: { ...env, RDC_FIXTURE_ARCH: arch, RDC_FIXTURE_UID: rootUser ? '0' : '1000' },
      stdio: ['ignore', 'pipe', 'pipe'], encoding: 'utf8', timeout: 10000,
    });
  }
  return { root, bin, assets, work, tmp, log, requests, asset, manager, launch };
}
function pass(result) { assert.equal(result.status, 0, result.stderr); }
function fail(result) { assert.notEqual(result.status, 0, result.stderr); }
function empty(path) { assert.deepEqual(readdirSync(path), []); }
test('default Stable Portable', t => {
  const f = launcherFixture(t); f.asset(X64, 'stable');
  const result = f.launch(); pass(result);
  assert.match(result.stdout, /Stable/); assert.match(read(f.log), /--portable --temporary/);
  assert.match(read(f.requests), /\/latest\/download\/latest.txt/);
  assert.doesNotMatch(read(f.requests), /\/download\/nightly\//); empty(f.tmp);
});
test('explicit Nightly on all Linux architectures', t => {
  const f = launcherFixture(t);
  for (const [arch, target] of [['x86_64', X64], ['aarch64', ARM64], ['armv7l', ARM7]]) {
    f.asset(target); pass(f.launch(['--nightly'], arch)); empty(f.tmp);
  }
  assert.equal(read(f.log).split('--portable --temporary').length - 1, 3);
  assert.doesNotMatch(read(f.requests), /\/latest\/download\//);
});
test('verbose is explicit and portable-only', t => {
  const f = launcherFixture(t); f.asset(X64);
  pass(f.launch(['--nightly','--verbose']));
  assert.match(read(f.log), /--portable --temporary.*--verbose/);
  f.manager('apt-get');
  fail(f.launch(['--nightly','--install','--verbose'], 'x86_64', true));
});
test('missing Stable does not fall back', t => {
  const f = launcherFixture(t); rmSync(join(f.assets, 'stable-pointer')); f.asset(X64);
  const result = f.launch(); fail(result); assert.match(result.stderr, /--nightly/);
  assert.doesNotMatch(read(f.requests), /\/download\/nightly\//); assert.ok(!existsSync(f.log));
});
test('explicit install uses matching channel', t => {
  const f = launcherFixture(t); f.manager('apt-get'); f.asset(X64, 'stable', '.deb');
  const installed = f.launch(['--install'], 'x86_64', true);
  pass(installed); assert.match(read(f.log), /\.deb/);
  assert.match(installed.stdout, /remote-device-commander start/);
  assert.match(installed.stdout, /remote-device-commander status/);
  assert.match(installed.stdout, /remote-device-commander stop/);
  assert.doesNotMatch(installed.stdout, /systemctl enable|rc-update add/);
  assert.match(installed.stdout, /starts automatically after approval/);
  assert.match(installed.stdout, /^  remote-device-commander register$/m);
  assert.doesNotMatch(installed.stdout, /--data-dir|--once|Ctrl\+C/);
  const custom = f.launch(['--install', '--server', 'https://rdc.example'], 'x86_64', true);
  pass(custom);
  assert.match(custom.stdout, /^  remote-device-commander register --server https:\/\/rdc\.example$/m);
  assert.doesNotMatch(read(f.log), /--portable/); empty(f.tmp);
  rmSync(f.log); f.asset(X64, 'nightly', '.deb');
  pass(f.launch(['--nightly', '--install'], 'x86_64', true)); assert.ok(read(f.log).includes(PREFIX));
});
test('RPM and APK selection; unsupported ARMv7 RPM', t => {
  const f = launcherFixture(t); f.manager('rpm'); f.asset(ARM64, 'nightly', '.rpm');
  pass(f.launch(['--install', '--nightly'], 'aarch64', true)); assert.match(read(f.log), /\.rpm/);
  rmSync(f.log); fail(f.launch(['--install', '--nightly'], 'armv7l', true)); assert.ok(!existsSync(f.log));
  rmSync(join(f.bin, 'rpm')); f.manager('apk'); f.asset(ARM7, 'stable', '.apk');
  pass(f.launch(['--install'], 'armv7l', true));
  assert.match(read(f.log), /verify /); assert.match(read(f.log), /add /); assert.doesNotMatch(read(f.log), /--allow-untrusted/);
});
test('bad checksum blocks execution and installation', t => {
  const f = launcherFixture(t); put(f.asset(X64), 'corrupted'); fail(f.launch(['--nightly']));
  f.manager('apt-get'); put(f.asset(X64, 'stable', '.deb'), 'corrupted');
  fail(f.launch(['--install'], 'x86_64', true)); assert.ok(!existsSync(f.log)); empty(f.tmp);
});
test('install requires root; invalid or conflicting options fail before download', t => {
  const f = launcherFixture(t); f.manager('apt-get');
  for (const args of [['--install'], ['--nightly','--stable'], ['--portable','--install'], ['--unknown']]) fail(f.launch(args));
  assert.ok(!existsSync(f.requests)); assert.ok(!existsSync(f.log));
});
test('invalid pointer and unsupported architecture', t => {
  const f = launcherFixture(t); put(join(f.assets, 'stable-pointer'), PREFIX + '\n');
  fail(f.launch()); fail(f.launch(['--nightly'], 'mips')); assert.ok(!existsSync(f.log));
});
test('progress and stage errors are visible', t => {
  const f = launcherFixture(t), path = f.asset(X64);
  const result = f.launch(['--nightly']); pass(result);
  const stages = ['Starting launcher', 'Resolving Nightly release', 'Downloading SHA256SUMS',
    'Downloading client', 'Verifying SHA-256', 'Running native self-check', 'Starting portable client',
    'Client exited', 'Removing temporary files'];
  const positions = stages.map(stage => result.stderr.indexOf(stage));
  assert.ok(positions.every(position => position >= 0));
  assert.deepEqual(positions, [...positions].sort((a,b) => a-b));
  put(path, 'damaged'); const failure = f.launch(['--nightly']); fail(failure);
  assert.match(failure.stderr, /SHA-256 verification failed/); assert.doesNotMatch(failure.stderr, /Starting portable client/);
  assert.match(failure.stderr, /Removing temporary files/);
});
test('missing manifest reports download failure', t => {
  const f = launcherFixture(t), result = f.launch(['--nightly']); fail(result);
  assert.match(result.stderr, /Downloading SHA256SUMS/); assert.match(result.stderr, /SHA256SUMS download failed/);
  assert.doesNotMatch(result.stderr, /Starting portable client/);
});
test('existing directory remains untouched', t => {
  const f = launcherFixture(t); f.asset(X64); symlinkSync(f.assets, join(f.work, 'rdc-portable'), 'dir');
  pass(f.launch(['--nightly'])); assert.ok(lstatSync(join(f.work, 'rdc-portable')).isSymbolicLink()); empty(f.tmp);
});
