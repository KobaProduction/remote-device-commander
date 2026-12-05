// Offline acceptance of the exact native artifact, not a substitute for real device WSS.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, copyFileSync, chmodSync, statSync, readdirSync, existsSync, renameSync, symlinkSync, rmSync, realpathSync, accessSync, constants } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname, delimiter, isAbsolute } from 'node:path';
import { randomUUID } from 'node:crypto';

const ORIGIN = 'https://fixture.invalid';
const windows = process.platform === 'win32';
const read = path => readFileSync(path, 'utf8');
const bytes = path => readFileSync(path);
const parse = path => JSON.parse(read(path));
const mode = path => statSync(path).mode & 0o777;
const put = (path, data) => writeFileSync(path, data);
const decode = data => Buffer.from(data, 'base64');
const encode = data => Buffer.from(data).toString('base64');
function save(path, data) { put(path, data); if (!windows) chmodSync(path, 0o600); }
function privateDir(path, recursive = false) { mkdirSync(path, { mode: 0o700, recursive }); }
function same(path, original) { assert.deepEqual(bytes(path), original); }
function absent(root, names) { assert.ok(names.every(name => !existsSync(join(root, name)))); }

function runCommand(executable, args, cwd, env, input) {
  const result = spawnSync(executable, args, { cwd, env, input, encoding: 'utf8',
    stdio: [input === undefined ? 'ignore' : 'pipe', 'pipe', 'pipe'], timeout: 30000 });
  if (result.error) throw result.error;
  return result;
}
function assertResult(result, args, succeeds, expected) {
  assert.equal(result.status, succeeds ? 0 : 1, 'Unexpected exit for ' + (args[0] ?? '<no arguments>') + ': ' + result.stderr.slice(-500));
  if (expected) assert.ok(result.stderr.includes(expected), 'Missing diagnostic: ' + expected);
  return result;
}
function snapshot(profile) {
  assert.deepEqual(readdirSync(profile).sort(), ['device.json', 'runtime.lock']);
  const document = join(profile, 'device.json');
  if (!windows) { assert.equal(mode(profile), 0o700); assert.equal(mode(document), 0o600); }
  return bytes(document);
}
function powerShell(script, data, cwd, env) {
  return runCommand('pwsh', ['-NoProfile', '-NonInteractive', '-Command', script], cwd, env, JSON.stringify(data));
}
function unprotect(document, cwd, env) {
  const prefix = Buffer.from('RDC-DPAPI-USER-v1\0'), stored = decode(document.private_key_base64);
  assert.ok(stored.subarray(0, prefix.length).equals(prefix));
  const entropy = Buffer.from('RDC-DEVICE-KEY-v1\0' + document.server + '\0' + document.device_uuid);
  const result = powerShell(
    "$ErrorActionPreference='Stop'; $d=[Console]::In.ReadToEnd() | ConvertFrom-Json; " +
    "$key=[Security.Cryptography.ProtectedData]::Unprotect([Convert]::FromBase64String($d.ciphertext),[Convert]::FromBase64String($d.entropy),[Security.Cryptography.DataProtectionScope]::CurrentUser); " +
    "try { if ($key.Length -lt 1 -or $key.Length -gt 65536) { throw 'Invalid decrypted fixture size' }; [Console]::Write([Convert]::ToBase64String($key)) } finally { [Array]::Clear($key,0,$key.Length) }",
    { ciphertext: encode(stored.subarray(prefix.length)), entropy: encode(entropy) }, cwd, env);
  assert.equal(result.status, 0, 'Independent Windows DPAPI oracle failed');
  return decode(result.stdout.trim());
}
function legacy(directory, data, key, csr) {
  privateDir(directory);
  save(join(directory, 'device.env'), 'RDC_SERVER=' + data.server + '\nRDC_DEVICE_UUID=' + data.device_uuid + '\n');
  save(join(directory, 'device.key'), key);
  if (csr) save(join(directory, 'device.csr'), csr);
  privateDir(join(directory, 'files'));
  put(join(directory, 'files', 'keep.bin'), Buffer.from([102, 105, 120, 116, 117, 114, 101, 0, 255]));
}
function checkMigration(f, data, key) {
  const { root, run, work, env } = f, migrated = join(root, 'legacy');
  legacy(migrated, data, key, windows ? null : decode(data.csr_base64));
  run(['--init', '--data-dir', migrated], { expected: 'Migrated native identity' });
  const result = parse(join(migrated, 'device.json'));
  for (const field of ['server', 'device_uuid']) assert.equal(result[field], data[field]);
  assert.equal(result.file_root, 'files');
  if (windows) { assert.equal(result.legacy_provisioned, true); assert.deepEqual(unprotect(result, work, env), key); }
  else for (const field of ['private_key_base64', 'csr_base64']) assert.equal(result[field], data[field]);
  same(join(migrated, 'files', 'keep.bin'), Buffer.from([102, 105, 120, 116, 117, 114, 101, 0, 255]));
  absent(migrated, ['device.env', 'device.key', 'device.csr']);
  const original = bytes(join(migrated, 'device.json'));
  run(['--init', '--data-dir', migrated]); same(join(migrated, 'device.json'), original);
  if (!windows) {
    const broken = join(root, 'broken-legacy');
    legacy(broken, data, key, Buffer.from('bad CSR fixture'));
    const before = ['device.env','device.key','device.csr'].map(name => [name, bytes(join(broken, name))]);
    run(['--init', '--data-dir', broken], { succeeds: false });
    assert.ok(!existsSync(join(broken, 'device.json')));
    for (const [name, value] of before) same(join(broken, name), value);
  }
  console.log('PASS native legacy migration and preserved identity and user files');
}
function lockRejection(f, profile) {
  const { binary, work, env, command } = f;
  const lock = join(profile, 'runtime.lock'), args = ['--init', '--portable'];
  const result = windows
    ? powerShell(
      "$ErrorActionPreference='Stop'; $d=[Console]::In.ReadToEnd() | ConvertFrom-Json; " +
      "$lock=[IO.File]::Open($d.lock,[IO.FileMode]::Open,[IO.FileAccess]::ReadWrite,[IO.FileShare]::ReadWrite); " +
      "try { $lock.Lock(0,1); try { $a=[string[]]@($d.args); $exe=$d.binary; & $exe @a; $code=$LASTEXITCODE } finally { $lock.Unlock(0,1) } } finally { $lock.Dispose() }; exit $code",
      { binary, lock, args }, work, env)
    : (() => { const [exe, ...parameters] = command(binary, args); return runCommand('flock', ['-n', lock, exe, ...parameters], work, env); })();
  assertResult(result, args, false, 'ResourceExhausted');
}
function checkNegative(f, profile, original, other, key) {
  const { run } = f, document = join(profile, 'device.json'), data = JSON.parse(original);
  const mutations = [
    { version: 999 }, { server: windows ? 'wss://different.invalid/device/v1/connect' : 'http://fixture.invalid' },
    { device_uuid: windows ? randomUUID() : '00000000-0000-0000-0000-000000000000' },
    { private_key_base64: 'not-base64!' }, { csr_base64: other.csr_base64 }, { unexpected_field: true },
  ];
  if (windows) {
    const protectedKey = decode(data.private_key_base64); protectedKey[protectedKey.length - 1] ^= 1;
    mutations.push({ private_key_base64: encode(key) }, { private_key_base64: encode(protectedKey) }, { private_key_base64: other.private_key_base64 });
  } else mutations.push({ csr_base64: encode('invalid request') });
  const invalid = [...mutations.map(change => Buffer.from(JSON.stringify({ ...data, ...change }))),
    Buffer.from('{'), Buffer.alloc(128 * 1024 + 1, 32)];
  for (const raw of invalid) {
    save(document, raw); run(['--init', '--portable'], { succeeds: false }); same(document, raw);
  }
  save(document, original);
  if (!windows) {
    chmodSync(document, 0o644); run(['--init', '--portable'], { succeeds: false, expected: 'Unauthenticated' }); chmodSync(document, 0o600);
  }
  lockRejection(f, profile);
  if (!windows) {
    const moved = join(profile, 'owned-original'); renameSync(document, moved); symlinkSync('owned-original', document);
    run(['--init', '--portable'], { succeeds: false }); same(moved, original);
    rmSync(document); renameSync(moved, document);
  }
  run(['--init', '--portable']); assert.deepEqual(snapshot(profile), original);
  console.log('PASS invalid/oversize JSON, wrong identity, cross-process lock and platform-specific protection');
}
function serviceArguments(state, config) {
  return ['--data-dir', state, '--config', join(state, 'device.json'), '--legacy-config', config, '--file-root', join(state, 'files')];
}
function checkServiceProfiles(f, data, key) {
  const { root, run } = f, state = join(root, 'service-state'), files = join(state, 'files'), external = join(root, 'etc-service');
  privateDir(state); privateDir(files); privateDir(external);
  const config = join(external, 'device.env'), args = serviceArguments(state, config), document = join(state, 'device.json');
  run(['--init', ...args], { cwd: files, succeeds: false }); assert.ok(!existsSync(document));
  run(['--init','--data-dir',state,'--file-root',files,'--server',ORIGIN], { cwd: files, expected: 'generated P-256' });
  const original = bytes(document); assert.equal(mode(document), 0o600); assert.equal(JSON.parse(original).file_root, files);
  run(['--init', ...args], { cwd: files, expected: 'Working directory: ' + files }); same(document, original);
  absent(state, ['device.env','device.key','device.csr']);
  const old = join(root, 'legacy-service');
  legacy(old, data, key, null); renameSync(join(old, 'device.env'), config);
  const configBefore = bytes(config), oldArgs = serviceArguments(old, config), oldFiles = join(old, 'files');
  const migrated = join(old, 'device.json');
  run(['--init', ...oldArgs], { cwd: oldFiles, expected: 'Migrated' });
  const content = bytes(migrated), parsed = JSON.parse(content);
  for (const field of ['server','device_uuid','private_key_base64']) assert.equal(parsed[field], data[field]);
  assert.equal(parsed.legacy_provisioned, true); assert.ok(!existsSync(join(old,'device.key')));
  same(join(oldFiles,'keep.bin'), Buffer.from([102,105,120,116,117,114,101,0,255])); same(config, configBefore);
  save(config, 'stale legacy fixture'); run(['--init', ...oldArgs], { cwd: oldFiles }); same(migrated, content);
  save(migrated, '{'); run(['--init', ...oldArgs], { cwd: oldFiles, succeeds: false }); assert.equal(read(migrated), '{');
  save(migrated, content); run(['--init', ...oldArgs], { cwd: oldFiles });
  const lost = join(root, 'lost-service'), lostFiles = join(lost,'files');
  privateDir(lost); privateDir(lostFiles); put(join(lostFiles,'keep.txt'), 'must not disappear');
  run(['--init','--data-dir',lost,'--file-root',lostFiles,'--server',ORIGIN], { cwd: lostFiles, succeeds: false });
  assert.ok(!existsSync(join(lost,'device.json'))); assert.equal(read(join(lostFiles,'keep.txt')), 'must not disappear');
  console.log('PASS precreated service directories, migration and fail-closed recovery');
}
function fixture(root, source, runner) {
  const portable = join(root, 'portable'), installed = join(root, 'installed'), work = join(root, 'work');
  for (const path of [portable, installed, work]) mkdirSync(path);
  const name = windows ? 'rdc-client.exe' : 'rdc-client', binary = join(portable, name), installedBinary = join(installed, name);
  copyFileSync(source, binary); copyFileSync(source, installedBinary);
  if (!windows) { chmodSync(binary, 0o755); chmodSync(installedBinary, 0o755); }
  const userHome = join(root, 'user-state');
  const env = { ...process.env, PATH: installed + delimiter + process.env.PATH,
    [windows ? 'LOCALAPPDATA' : 'XDG_DATA_HOME']: userHome };
  const pathCheck = windows ? runCommand('where.exe', [name], work, env) : runCommand('sh', ['-c', 'command -v "$1"', 'sh', name], work, env);
  assert.equal(pathCheck.status, 0, 'Fixture PATH lookup failed');
  const resolvedBinary = realpathSync.native(pathCheck.stdout.trim().split(/\r?\n/)[0]);
  const actual = statSync(resolvedBinary, { bigint: true });
  const expected = statSync(installedBinary, { bigint: true });
  assert.ok(actual.isFile() && expected.isFile());
  assert.notEqual(expected.ino, 0n, 'Fixture filesystem must expose file identity');
  assert.equal(actual.dev, expected.dev, 'PATH resolved a different volume');
  assert.equal(actual.ino, expected.ino, 'PATH resolved a different executable');
  function command(executable, args) {
    if (!runner) return [executable, ...args];
    return [runner, isAbsolute(executable) ? executable : installedBinary, ...args];
  }
  function run(args, { executable = binary, cwd = work, succeeds = true, expected } = {}) {
    const [exe, ...parameters] = command(executable, args);
    return assertResult(runCommand(exe, parameters, cwd, env), args, succeeds, expected);
  }
  return { root, binary, installedBinary: resolvedBinary, portable, work, userHome, env, command, run };
}
function main() {
  const [binary, emulator, ...extra] = process.argv.slice(2);
  assert.ok(binary && !extra.length && ['linux', 'win32'].includes(process.platform) && (!windows || !emulator),
    'Usage: node scripts/test-client-native.mjs BINARY [LINUX_EMULATOR]');
  const source = realpathSync(binary), runner = emulator ? realpathSync(emulator) : null;
  if (runner) accessSync(runner, constants.X_OK);
  const root = mkdtempSync(join(tmpdir(), 'rdc-native-profile-'));
  try {
    const f = fixture(root, source, runner), { run, portable, userHome, installedBinary, work, env } = f;
    assert.match(run(['--self-check']).stdout, /terminal=ok binary=ok http_proxy=off/);
    for (const args of [[], ['--disable-tls-verification'], ['--enable-http-proxy']]) run(args, { succeeds: false });
    const info = JSON.parse(run(['--info']).stdout);
    assert.ok(info.os === (windows ? 'windows' : 'linux') && info.binary_architecture && info.memory_bytes > 0);
    assert.ok(!existsSync(join(portable,'rdc-data')) && !existsSync(userHome));
    run(['--init','--portable','--server',ORIGIN], { expected: 'generated P-256' });
    const profile = join(portable, 'rdc-data'), original = snapshot(profile), data = JSON.parse(original);
    const key = windows ? unprotect(data, work, env) : decode(data.private_key_base64);
    assert.ok(key.subarray(0, 27).toString().startsWith('-----BEGIN PRIVATE KEY-----'));
    run(['--init','--portable'], { expected: windows ? undefined : 'Working directory: ' + work });
    assert.deepEqual(snapshot(profile), original);
    if (!windows) {
      run(['--init','--portable','--server','https://different.invalid'], { succeeds: false }); assert.deepEqual(snapshot(profile), original);
    }
    const installed = run(['--init','--server',ORIGIN], { executable: installedBinary, expected: 'generated P-256' });
    if (!windows) assert.ok(installed.stderr.includes('Working directory: ' + work));
    const installedProfile = join(userHome,'rdc-client'), installedBytes = snapshot(installedProfile), other = JSON.parse(installedBytes);
    run(['--init'], { executable: installedBinary }); assert.deepEqual(snapshot(installedProfile), installedBytes);
    assert.notEqual(other.device_uuid, data.device_uuid);
    if (windows) assert.notDeepEqual(unprotect(other, work, env), key);
    console.log('PASS portable and PATH profiles, independent identities and stable key');
    checkNegative(f, profile, original, other, key);
    checkMigration(f, data, key);
    if (!windows) checkServiceProfiles(f, data, key);
    key.fill(0);
    console.log('ALL ' + (runner ? 'EMULATED LINUX' : windows ? 'NATIVE WINDOWS' : 'NATIVE LINUX') + ' PROFILE CHECKS PASSED');
  } finally { rmSync(root, { recursive: true, force: true }); }
}
main();
