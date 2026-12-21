// Release build tooling; uses the existing pinned Node runtime, not the device runtime.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import {
  chmodSync, closeSync, copyFileSync, lstatSync, mkdirSync, mkdtempSync, openSync,
  readFileSync, readSync, readdirSync, renameSync, rmSync, writeFileSync,
} from 'node:fs';
import { dirname, join, resolve } from 'node:path';

export const TARGETS = {
  'x86_64-unknown-linux-musl': ['', '.deb', '.rpm', '.apk'],
  'aarch64-unknown-linux-musl': ['', '.deb', '.rpm', '.apk'],
  'armv7-unknown-linux-musleabihf': ['', '.deb', '.apk'],
  'x86_64-pc-windows-msvc': ['.exe', '.msi'],
  'aarch64-pc-windows-msvc': ['.exe', '.msi'],
};
export const KEY = 'rdc-alpine-apk-release.rsa.pub';
const read = path => readFileSync(path, 'utf8');
const put = (path, text) => writeFileSync(path, text, 'utf8');
const validCommit = commit => /^[a-f0-9]{40}$/.test(commit);
const numericVersion = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/;
function require(condition, message) {
  if (!condition) throw new Error(message);
}

function versionParts(base, pattern) {
  require(pattern.test(base), 'Expected numeric version');
  return base.split('.').map(BigInt);
}
function formatVersion(parts, commit) {
  require(validCommit(commit), 'Expected full commit');
  require(parts[0] <= 255n && parts[1] <= 255n && parts[2] <= 65535n,
    'Version exceeds MSI field limits');
  return parts.join('.') + '+' + commit.slice(0, 12);
}
export function nightlyVersion(base, number, commit) {
  require(/^[1-9][0-9]*$/.test(String(number)), 'Expected positive build number');
  const parts = versionParts(base, /^[0-9]+\.[0-9]+\.[0-9]+$/);
  parts[2] += BigInt(number);
  return formatVersion(parts, commit);
}
export function stableVersion(version, commit) {
  return formatVersion(versionParts(version, numericVersion), commit);
}
function cargoVersion() {
  const cwd = resolve(import.meta.dirname, '../services/client');
  const data = JSON.parse(execFileSync('cargo', ['metadata', '--locked', '--no-deps', '--format-version', '1'], { cwd, encoding: 'utf8' }));
  const pkg = data.packages.find(pkg => pkg.name === 'remote-device-commander');
  require(pkg, 'Missing client Cargo package');
  return pkg.version;
}

export function digest(path) {
  const hash = createHash('sha256');
  const fd = openSync(path, 'r');
  try {
    const buffer = Buffer.alloc(1024 * 1024);
    let count;
    while ((count = readSync(fd, buffer, 0, buffer.length, null)) !== 0) {
      hash.update(buffer.subarray(0, count));
    }
    return hash.digest('hex');
  } finally { closeSync(fd); }
}
function metadata(path) {
  const result = Object.create(null);
  for (const line of read(path).split(/\r?\n/)) {
    const split = line.indexOf('=');
    if (split < 0) continue;
    const key = line.slice(0, split);
    require(!Object.hasOwn(result, key), 'Duplicate metadata: ' + key);
    result[key] = line.slice(split + 1);
  }
  return result;
}
function exactSet(actual, expected, message) {
  const list = [...actual], keys = new Set(list);
  require(list.length === expected.size && keys.size === expected.size &&
    [...keys].every(name => expected.has(name)), message);
}
function regular(path) {
  require(lstatSync(path).isFile(), 'Not a regular file: ' + path);
}
function directory(path) {
  require(lstatSync(path).isDirectory(), 'Not a regular directory: ' + path);
}
function lines(path) {
  return read(path).replace(/\r?\n$/, '').split(/\r?\n/);
}
function verifyChecksums(root, checksumFile, expected, nested = false) {
  const checksums = new Map();
  regular(join(root, checksumFile));
  const pattern = nested ? /^([a-f0-9]{64})  ([A-Za-z0-9._/-]+)$/ : /^([a-f0-9]{64})  ([A-Za-z0-9._-]+)$/;
  for (const line of lines(join(root, checksumFile))) {
    const match = pattern.exec(line);
    require(match, 'Invalid checksum entry: ' + checksumFile);
    const [, checksum, name] = match;
    require(expected.has(name) && !checksums.has(name), 'Unexpected or duplicate checksum: ' + name);
    require(digest(join(root, name)) === checksum, 'Checksum mismatch: ' + name);
    checksums.set(name, checksum);
  }
  exactSet(checksums.keys(), expected, 'Incomplete checksums: ' + root);
  return checksums;
}
function tree(root, prefix = '') {
  directory(root);
  return readdirSync(root).sort().flatMap(name => {
    const path = join(root, name), relative = prefix + name, stat = lstatSync(path);
    if (stat.isDirectory()) return tree(path, relative + '/');
    require(stat.isFile(), 'Linked or non-regular artifact: ' + path);
    return [relative];
  });
}
function verifiedTree(root) {
  const actual = new Set(tree(root));
  require(actual.delete('SHA256SUMS'), 'Missing artifact checksums');
  return verifyChecksums(root, 'SHA256SUMS', actual, true);
}
export function writeChecksums(root, filename = 'SHA256SUMS') {
  const entries = tree(root).filter(name => name !== filename).sort();
  put(join(root, filename), entries.map(name => digest(join(root, name)) + '  ' + name + '\n').join(''));
}
function requireAbsent(path) {
  try {
    lstatSync(path);
  } catch (error) {
    if (error.code === 'ENOENT') return;
    throw error;
  }
  throw new Error('Destination already exists: ' + path);
}
function atomicOutput(destination, build) {
  requireAbsent(destination);
  const parent = dirname(resolve(destination));
  mkdirSync(parent, { recursive: true });
  const temp = mkdtempSync(join(parent, '.rdc-release-'));
  const stage = join(temp, 'bundle');
  mkdirSync(stage);
  try {
    build(stage);
    requireAbsent(destination);
    renameSync(stage, destination);
  } finally { rmSync(temp, { recursive: true, force: true }); }
}
function checkFields(info, expected, target) {
  for (const [key, value] of Object.entries(expected)) {
    require(info[key] === value, 'Missing ' + key + ' evidence: ' + target);
  }
}
function checkEvidence(target, info) {
  require(info.features === 'wss,http-proxy', 'Wrong features: ' + target);
  require(info.package_upgrade_fixture === 'same_executable_lower_version', 'Incorrect upgrade evidence: ' + target);
  if (target.endsWith('-msvc')) {
    checkFields(info, { native_self_check: 'passed', native_msi_install_upgrade_path_remove: 'passed' }, target);
    return 'native';
  }
  const execution = target.startsWith('armv7-') ? 'emulated' : 'native';
  checkFields(info, {
    execution, target_tests: 'passed', target_self_check: 'passed',
    deb_install_upgrade_repeat_remove: 'passed', apk_install_upgrade_repeat_remove: 'passed',
    apk_signing: 'ephemeral_ci_only', booted_service_runtime: 'not_run',
    ...(execution === 'native' ? {
      rpm_payload_identity: 'passed', rpm_install_upgrade_repeat_remove: 'fedora44_container_passed',
    } : { rpm: 'not_built_no_supported_fedora44_armv7' }),
  }, target);
  return execution;
}
function targetName(target) { return 'remote-device-commander-' + target; }
function payloadNames(target) { return TARGETS[target].map(suffix => targetName(target) + suffix); }
function candidateFiles(target) {
  const name = targetName(target);
  return new Set([...payloadNames(target), name + '.manifest', name + '.build-info',
    ...(TARGETS[target].includes('.apk') ? [name + '.apk-info', 'rdc-candidate.rsa.pub'] : [])]);
}
function versionMatches(version, commit) {
  return typeof version === 'string' && /^[0-9]+\.[0-9]+\.[0-9]+\+[a-f0-9]{12}$/.test(version) &&
    version.endsWith('+' + commit.slice(0, 12));
}
function stageTarget(source, stage, target, commit, version) {
  const name = targetName(target), folder = join(source, name + '-' + commit);
  directory(folder);
  const expected = candidateFiles(target), checksumFile = name + '.sha256';
  exactSet(readdirSync(folder), new Set([...expected, checksumFile]), 'Wrong candidate files: ' + target);
  for (const filename of readdirSync(folder)) regular(join(folder, filename));
  const sums = verifyChecksums(folder, checksumFile, expected);
  const manifest = metadata(join(folder, name + '.manifest'));
  const info = metadata(join(folder, name + '.build-info'));
  require(versionMatches(manifest.version, commit) && (version === null || manifest.version === version),
    'Wrong or inconsistent candidate version: ' + target);
  require(manifest.target === target && info.commit === commit, 'Wrong target or commit: ' + target);
  const abi = target.endsWith('-msvc') ? 'windows-msvc' : 'static-musl';
  require(manifest.abi === abi, 'Wrong ABI: ' + target);
  const execution = checkEvidence(target, info), output = join(stage, target);
  mkdirSync(output);
  for (const filename of [...expected, checksumFile].sort()) {
    copyFileSync(join(folder, filename), join(output, filename));
    if (filename === name) chmodSync(join(output, filename), 0o755);
  }
  return { version: manifest.version, entry: {
    target, abi, execution,
    files: payloadNames(target).sort().map(filename => ({
      name: filename, path: target + '/' + filename,
      size_bytes: lstatSync(join(folder, filename)).size, sha256: sums.get(filename),
    })),
    checksums: target + '/' + checksumFile, build_info: target + '/' + name + '.build-info',
    apk_public_key: TARGETS[target].includes('.apk') ? target + '/rdc-candidate.rsa.pub' : null,
  }};
}
function escapeHtml(text) {
  return String(text).replace(/[&<>"']/g, char => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#x27;' })[char]);
}
function renderIndex(catalog) {
  const parts = [
    '<!doctype html><html lang="en"><meta charset="utf-8">',
    '<meta name="viewport" content="width=device-width, initial-scale=1">',
    '<title>RDC client candidates</title>',
    '<h1>Remote Device Commander client candidates</h1>',
    '<p>Version: ' + escapeHtml(catalog.version) + '</p>',
    '<p>Verified CI candidates, not signed public releases. ARMv7 is emulated; APK keys are candidate-only. Runtime enrollment is separate.</p>',
    '<p>For a downloaded Linux ELF, set its executable bit before running it. Installers are separate packages and never auto-enroll a device.</p>',
    '<p><a href="catalog.json">Manifest</a> | <a href="SHA256SUMS">SHA-256 sums</a></p>',
  ];
  for (const entry of catalog.targets) {
    parts.push('<h2>' + escapeHtml(entry.target) + ' (' + entry.execution + ')</h2><ul>');
    for (const file of entry.files) parts.push('<li><a download href="' + escapeHtml(file.path) + '">' +
      escapeHtml(file.name) + '</a> (' + file.size_bytes.toLocaleString('en-US') + ' bytes)</li>');
    parts.push('<li><a href="' + entry.checksums + '">Checksums</a> | <a href="' + entry.build_info + '">Build evidence</a></li>');
    if (entry.apk_public_key) parts.push('<li><a download href="' + entry.apk_public_key + '">Candidate APK public key</a></li>');
    parts.push('</ul>');
  }
  return [...parts, '</html>', ''].join('\n');
}
function writeJson(path, data) { put(path, JSON.stringify(data, null, 2) + '\n'); }

export function stageRelease(source, destination, commit) {
  require(validCommit(commit), 'Expected exact full commit SHA');
  directory(source);
  exactSet(readdirSync(source), new Set(Object.keys(TARGETS).map(target => targetName(target) + '-' + commit)),
    'Candidate target set is incomplete or unexpected');
  atomicOutput(destination, stage => {
    const catalog = { schema: 1, channel: 'candidate', commit, version: null, release_signature: null, targets: [] };
    for (const target of Object.keys(TARGETS)) {
      const result = stageTarget(source, stage, target, commit, catalog.version);
      catalog.version = result.version;
      catalog.targets.push(result.entry);
    }
    writeJson(join(stage, 'catalog.json'), catalog);
    put(join(stage, 'index.html'), renderIndex(catalog));
    writeChecksums(stage);
  });
}
function verifySigning(signed, commit, version, fingerprint) {
  const sums = verifiedTree(signed);
  checkFields(metadata(join(signed, 'signing-info')), {
    commit, version, public_key_sha256: fingerprint,
  }, 'protected signing');
  checkFields(metadata(join(signed, 'verification-info')), {
    signature_verification: 'passed', unknown_key_rejection: 'passed',
    installed_payload_identity: 'passed', install_self_check_remove: 'passed',
  }, 'protected signing');
  const expected = new Set([KEY, 'signing-info', 'verification-info']);
  for (const target of Object.keys(TARGETS)) {
    if (!TARGETS[target].includes('.apk')) continue;
    const apk = target + '/' + targetName(target) + '.apk';
    expected.add(apk); expected.add(apk + '-info');
  }
  exactSet(sums.keys(), expected, 'Unexpected signed artifact set');
}
function verifyCatalog(candidate, commit, stable) {
  const catalog = JSON.parse(read(join(candidate, 'catalog.json')));
  require(catalog.schema === 1 && catalog.channel === 'candidate' && catalog.commit === commit &&
    catalog.release_signature === null && versionMatches(catalog.version, commit), 'Wrong candidate identity');
  if (stable !== undefined) require(stableVersion(stable, commit) === catalog.version, 'Wrong stable version');
  exactSet(catalog.targets.map(entry => entry.target), new Set(Object.keys(TARGETS)), 'Wrong target set');
  return catalog;
}
function flattenTarget(entry, candidate, signed, sums, out, prefix) {
  const target = entry.target, name = targetName(target);
  exactSet(entry.files.map(file => file.name), new Set(payloadNames(target)), 'Wrong payload set: ' + target);
  for (const file of entry.files) {
    const filename = file.name, path = target + '/' + filename;
    require(file.path === path && sums.get(path) === file.sha256 &&
      lstatSync(join(candidate, path)).size === file.size_bytes, 'Invalid catalog entry: ' + path);
    const apk = filename.endsWith('.apk');
    if (apk && !signed) continue;
    const asset = prefix + filename;
    copyFileSync(join(apk ? signed : candidate, path), join(out, asset));
    Object.assign(file, { path: asset, sha256: digest(join(out, asset)), size_bytes: lstatSync(join(out, asset)).size });
    if (apk) copyFileSync(join(signed, path + '-info'), join(out, asset + '-info'));
  }
  for (const suffix of ['.manifest', '.build-info']) {
    const path = target + '/' + name + suffix;
    require(sums.has(path), 'Missing build evidence: ' + path);
    copyFileSync(join(candidate, path), join(out, prefix + name + suffix));
  }
  entry.files = entry.files.filter(file => signed || !file.name.endsWith('.apk'));
  entry.build_info = prefix + name + '.build-info';
  entry.checksums = prefix + 'SHA256SUMS';
  entry.apk_public_key = signed && TARGETS[target].includes('.apk') ? prefix + KEY : null;
}
export function prepareRelease(candidate, signed, destination, commit, fingerprint, stable) {
  require(validCommit(commit) && /^[a-f0-9]{64}$/.test(fingerprint), 'Invalid commit or signing fingerprint');
  const sums = verifiedTree(candidate);
  const catalog = verifyCatalog(candidate, commit, stable);
  require(stable === undefined || signed, 'Stable requires permanently signed APKs');
  if (signed) verifySigning(signed, commit, catalog.version, fingerprint);
  const channel = stable === undefined ? 'nightly' : 'stable';
  const prefix = channel + '-' + catalog.version.replace('+', '-') + '-';
  atomicOutput(destination, out => {
    if (signed) for (const filename of [KEY, 'signing-info', 'verification-info']) {
      copyFileSync(join(signed, filename), join(out, prefix + filename));
    }
    for (const entry of catalog.targets) flattenTarget(entry, candidate, signed, sums, out, prefix);
    Object.assign(catalog, {
      channel, alpine_signing_key_sha256: signed ? fingerprint : null,
      alpine_packages: signed ? 'signed' : 'withheld',
    });
    writeJson(join(out, prefix + 'catalog.json'), catalog);
    writeChecksums(out, prefix + 'SHA256SUMS');
  });
}
function main(args) {
  const [command, ...parameters] = args;
  if (command === 'version' && (parameters.length === 2 || parameters.length === 3)) {
    const [number, commit, stable] = parameters;
    console.log(stable ? stableVersion(stable, commit) : nightlyVersion(cargoVersion(), number, commit));
  } else if (command === 'stage' && parameters.length === 3) {
    stageRelease(...parameters);
  } else if (command === 'prepare' && parameters.length >= 5) {
    const [candidate, signed, destination, commit, fingerprint, ...options] = parameters;
    if (options.length === 0) prepareRelease(candidate, signed, destination, commit, fingerprint);
    else if (options.length === 1 && options[0] === '--without-apk') prepareRelease(candidate, null, destination, commit, fingerprint);
    else if (options.length === 2 && options[0] === '--stable-version') prepareRelease(candidate, signed, destination, commit, fingerprint, options[1]);
    else throw new Error('Invalid prepare arguments');
  } else throw new Error('Usage: client-release.mjs version|stage|prepare ...');
}
if (process.argv[1] && resolve(process.argv[1]) === import.meta.filename) main(process.argv.slice(2));
