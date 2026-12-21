import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { TARGETS, KEY, digest, writeChecksums, stageRelease } from './client-release.mjs';

export const COMMIT = 'a'.repeat(40);
export const FINGERPRINT = 'b'.repeat(64);
export const VERSION = '0.1.0+' + COMMIT.slice(0, 12);
export const PREFIX = 'nightly-' + VERSION.replace('+', '-');
export const read = path => readFileSync(path, 'utf8');
export const json = path => JSON.parse(read(path));
export const put = (path, value) => writeFileSync(path, value);

export function rehash(folder, name) {
  put(join(folder, name + '.sha256'), readdirSync(folder).sort()
    .filter(file => !file.endsWith('.sha256'))
    .map(file => digest(join(folder, file)) + '  ' + file + '\n').join(''));
}

export function candidateFixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'rdc-release-test-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const source = join(root, 'source'), candidate = join(root, 'candidate');
  mkdirSync(source);
  for (const [target, suffixes] of Object.entries(TARGETS)) {
    const name = 'remote-device-commander-' + target, folder = join(source, name + '-' + COMMIT);
    mkdirSync(folder);
    for (const suffix of suffixes) put(join(folder, name + suffix), 'synthetic fixture');
    const windows = target.endsWith('-msvc'), emulated = target.startsWith('armv7-');
    put(join(folder, name + '.manifest'), 'version=' + VERSION + '\ntarget=' + target + '\nabi=' + (windows ? 'windows-msvc' : 'static-musl') + '\n');
    const info = ['commit=' + COMMIT, 'features=wss,http-proxy', 'package_upgrade_fixture=same_executable_lower_version'];
    if (windows) info.push('native_self_check=passed', 'native_msi_install_upgrade_path_remove=passed');
    else {
      info.push('target_tests=passed', 'target_self_check=passed', 'deb_install_upgrade_repeat_remove=passed',
        'apk_install_upgrade_repeat_remove=passed', 'apk_signing=ephemeral_ci_only', 'booted_service_runtime=not_run');
      if (emulated) info.push('execution=emulated', 'rpm=not_built_no_supported_fedora44_armv7');
      else info.push('execution=native', 'rpm_payload_identity=passed', 'rpm_install_upgrade_repeat_remove=fedora44_container_passed');
      put(join(folder, name + '.apk-info'), 'apk_version=0.1.0-r0\n');
      put(join(folder, 'rdc-candidate.rsa.pub'), 'synthetic public key fixture\n');
    }
    put(join(folder, name + '.build-info'), info.join('\n') + '\n');
    rehash(folder, name);
  }
  const name = 'remote-device-commander-' + Object.keys(TARGETS)[0];
  return { root, source, candidate, name, first: join(source, name + '-' + COMMIT) };
}

export function signedFixture(t) {
  const fixture = candidateFixture(t);
  stageRelease(fixture.source, fixture.candidate, COMMIT);
  const signed = join(fixture.root, 'signed'), output = join(fixture.root, 'output');
  mkdirSync(signed);
  put(join(signed, KEY), 'synthetic public key');
  put(join(signed, 'signing-info'), 'commit=' + COMMIT + '\nversion=' + VERSION + '\npublic_key_sha256=' + FINGERPRINT + '\n');
  put(join(signed, 'verification-info'), 'signature_verification=passed\nunknown_key_rejection=passed\ninstalled_payload_identity=passed\ninstall_self_check_remove=passed\n');
  for (const [target, suffixes] of Object.entries(TARGETS)) {
    if (!suffixes.includes('.apk')) continue;
    const folder = join(signed, target), name = 'remote-device-commander-' + target;
    mkdirSync(folder);
    put(join(folder, name + '.apk'), 'signed fixture');
    put(join(folder, name + '.apk-info'), 'apk_version=0.1.0-r0\n');
  }
  writeChecksums(signed);
  return { ...fixture, signed, output };
}
