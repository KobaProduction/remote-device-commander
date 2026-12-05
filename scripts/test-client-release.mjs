import assert from 'node:assert/strict';
import { test } from 'node:test';
import { mkdirSync, readdirSync, rmSync, renameSync, existsSync, symlinkSync } from 'node:fs';
import { join } from 'node:path';
import { TARGETS, digest, writeChecksums, stageRelease, prepareRelease, nightlyVersion, stableVersion } from './client-release.mjs';
import { COMMIT, FINGERPRINT, PREFIX, read, json, put, rehash, candidateFixture, signedFixture } from './client-release-fixtures.mjs';

function checkSums(root, filename) {
  for (const line of read(join(root, filename)).trimEnd().split('\n')) {
    const [checksum, name] = line.split('  ');
    assert.equal(digest(join(root, name)), checksum);
  }
}

test('complete candidate bundle', t => {
  const f = candidateFixture(t);
  stageRelease(f.source, f.candidate, COMMIT);
  const c = json(join(f.candidate, 'catalog.json'));
  assert.equal(c.targets.length, 5);
  assert.equal(c.targets.flatMap(x => x.files).length, 15);
  assert.equal(c.channel, 'candidate');
  assert.equal(c.release_signature, null);
  checkSums(f.candidate, 'SHA256SUMS');
});
const badCandidates = {
  'corrupted payload': f => put(join(f.first, f.name), 'changed'),
  'missing target': f => renameSync(f.first, join(f.root, 'missing')),
  'unexpected file': f => put(join(f.first, 'extra.bin'), 'extra'),
  'wrong commit despite valid checksums': f => {
    const path = join(f.first, f.name + '.build-info');
    put(path, read(path).replace(COMMIT, 'b'.repeat(40))); rehash(f.first, f.name);
  },
  'failed acceptance despite valid checksums': f => {
    const path = join(f.first, f.name + '.build-info');
    put(path, read(path).replace('apk_install_upgrade_repeat_remove=passed', 'apk_install_upgrade_repeat_remove=failed')); rehash(f.first, f.name);
  },
  'duplicate checksum': f => {
    const path = join(f.first, f.name + '.sha256'), text = read(path);
    put(path, text + text.split('\n')[0] + '\n');
  },
  'symlink payload': f => {
    const path = join(f.first, f.name);
    renameSync(path, join(f.root, 'external')); symlinkSync(join(f.root, 'external'), path);
  },
};
for (const [name, mutate] of Object.entries(badCandidates)) test('reject candidate: ' + name, t => {
  const f = candidateFixture(t); mutate(f);
  assert.throws(() => stageRelease(f.source, f.candidate, COMMIT));
  assert.equal(existsSync(f.candidate), false);
});
test('existing candidate destination is not overwritten', t => {
  const f = candidateFixture(t);
  mkdirSync(f.candidate); put(join(f.candidate, 'marker'), 'unchanged');
  assert.throws(() => stageRelease(f.source, f.candidate, COMMIT));
  assert.equal(read(join(f.candidate, 'marker')), 'unchanged');
});

function prepare(f, signed = f.signed, stable) {
  prepareRelease(f.candidate, signed, f.output, COMMIT, FINGERPRINT, stable);
}
test('complete signed nightly flat release', t => {
  const f = signedFixture(t); prepare(f);
  const c = json(join(f.output, PREFIX + '-catalog.json'));
  assert.equal(c.channel, 'nightly'); assert.equal(c.targets.length, 5);
  assert.equal(c.targets.flatMap(x => x.files).length, 15);
  for (const name of readdirSync(f.output)) {
    assert.ok(name.startsWith(PREFIX + '-')); assert.ok(!name.includes('rdc-candidate.rsa'));
  }
  for (const entry of c.targets) {
    for (const file of entry.files) {
      const asset = join(f.output, file.path);
      assert.equal(digest(asset), file.sha256);
      if (file.name.endsWith('.apk')) assert.equal(read(asset), 'signed fixture');
    }
    if (entry.apk_public_key) assert.equal(read(join(f.output, entry.apk_public_key)), 'synthetic public key');
  }
  checkSums(f.output, PREFIX + '-SHA256SUMS');
});
test('nightly withholds ephemeral APKs without protected signing', t => {
  const f = signedFixture(t); prepare(f, null);
  const c = json(join(f.output, PREFIX + '-catalog.json'));
  assert.equal(c.alpine_packages, 'withheld'); assert.equal(c.alpine_signing_key_sha256, null);
  assert.equal(c.targets.length, 5); assert.equal(c.targets.flatMap(x => x.files).length, 12);
  assert.ok(c.targets.every(x => x.apk_public_key === null));
  assert.ok(readdirSync(f.output).every(name => !name.includes('.apk') && !name.includes('.rsa')));
  checkSums(f.output, PREFIX + '-SHA256SUMS');
});
test('stable requires exact numeric version and signed APKs', t => {
  const f = signedFixture(t);
  for (const [signed, version] of [[null, '0.1.0'], [f.signed, '0.1.1'], [f.signed, '00.1.0']]) {
    assert.throws(() => prepare(f, signed, version)); assert.equal(existsSync(f.output), false);
  }
  prepare(f, f.signed, '0.1.0');
  const c = json(join(f.output, 'stable-0.1.0-' + COMMIT.slice(0, 12) + '-catalog.json'));
  assert.equal(c.channel, 'stable'); assert.equal(c.alpine_packages, 'signed');
  assert.equal(c.targets.flatMap(x => x.files).length, 15);
});
const badReleases = {
  'corrupt candidate': f => put(join(f.candidate, 'catalog.json'), '{}'),
  'wrong signing key': f => {
    const path = join(f.signed, 'signing-info'); put(path, read(path).replace(FINGERPRINT, 'c'.repeat(64))); writeChecksums(f.signed);
  },
  'missing APK': f => {
    rmSync(join(f.signed, Object.keys(TARGETS)[0], f.name + '.apk')); writeChecksums(f.signed);
  },
  'failed signature evidence': f => {
    const path = join(f.signed, 'verification-info');
    put(path, read(path).replace('signature_verification=passed', 'signature_verification=failed')); writeChecksums(f.signed);
  },
  'wrong catalog path with valid checksums': f => {
    const path = join(f.candidate, 'catalog.json'), c = json(path);
    c.targets[0].files[0].path = '../outside'; put(path, JSON.stringify(c)); writeChecksums(f.candidate);
  },
};
for (const [name, mutate] of Object.entries(badReleases)) test('reject release: ' + name, t => {
  const f = signedFixture(t); mutate(f);
  assert.throws(() => prepare(f)); assert.equal(existsSync(f.output), false);
});
test('nightly version increases numerically', () => {
  assert.equal(nightlyVersion('0.1.0', 12, COMMIT), '0.1.12+' + COMMIT.slice(0, 12));
  assert.equal(nightlyVersion('0.1.0', 13, COMMIT), '0.1.13+' + COMMIT.slice(0, 12));
});
test('stable version and MSI limits', () => {
  assert.equal(stableVersion('1.2.3', COMMIT), '1.2.3+' + COMMIT.slice(0, 12));
  for (const v of ['', '01.2.3', '1.2.3-rc', '256.0.0', '1.0.65536']) assert.throws(() => stableVersion(v, COMMIT));
  for (const [base, number, commit] of [['0.1.0', 65536, COMMIT], ['0.1.0', 0, COMMIT], ['0.1.0', 1, 'invalid'], ['0.1.0-rc', 1, COMMIT]]) {
    assert.throws(() => nightlyVersion(base, number, commit));
  }
});
