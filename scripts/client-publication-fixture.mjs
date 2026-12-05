// Isolated fake gh command. Never use real credentials/network.
import assert from 'node:assert/strict';
import { copyFileSync, existsSync, readdirSync, readFileSync, writeFileSync, statSync, rmSync } from 'node:fs';
import { basename, join } from 'node:path';

const root = process.env.RDC_FIXTURE_REMOTE;
assert.ok(root);
const release = join(root, 'release.json'), tag = join(root, 'tag'), assets = join(root, 'assets');
const args = process.argv.slice(2);
const read = path => readFileSync(path, 'utf8');
const json = path => JSON.parse(read(path));
const put = (path, data) => writeFileSync(path, data);
const option = name => args[args.indexOf(name) + 1];
function fail(message) { console.error(message); process.exit(1); }
function status(found) {
  console.log(found ? 'HTTP/2 200 OK' : 'HTTP/2 404 Not Found');
  process.exit(found ? 0 : 1);
}
function nightlyApi() {
  if (args.includes('-i')) status(args.at(-1).endsWith('/git/ref/tags/nightly') && existsSync(tag));
  if (args.includes('PATCH')) {
    assert.ok(args[3].endsWith('/git/refs/tags/nightly'));
    if (!existsSync(tag)) fail('gh: Not Found (HTTP 404)');
  } else if (args.includes('POST')) assert.ok(args.includes('ref=refs/tags/nightly'));
  else fail('unexpected API operation');
  put(tag, args.find(x => x.startsWith('sha=')).slice(4));
}
function nightly() {
  if (args[0] === 'api') return nightlyApi();
  assert.equal(args[0], 'release'); assert.equal(args[2], 'nightly');
  switch (args[1]) {
    case 'view': {
      if (!existsSync(release)) fail('release not found');
      const state = json(release);
      state.assets = readdirSync(assets).map(name => ({ name, size: statSync(join(assets, name)).size }));
      console.log(JSON.stringify(state)); break;
    }
    case 'create':
      assert.ok(['--draft', '--prerelease', '--latest=false'].every(x => args.includes(x)));
      put(release, JSON.stringify({ tagName: 'nightly', isDraft: true, isPrerelease: true })); break;
    case 'download':
      copyFileSync(join(assets, option('--pattern')), join(option('--dir'), option('--pattern'))); break;
    case 'upload': {
      const source = args[3], dest = join(assets, basename(source));
      const failure = process.env.RDC_FIXTURE_UPLOAD_FAILURE;
      if (failure && source.includes(failure)) fail('synthetic upload failure');
      if (existsSync(dest) && !args.includes('--clobber')) fail('duplicate asset');
      copyFileSync(source, dest); break;
    }
    case 'edit': {
      assert.ok(['--draft=false', '--prerelease', '--latest=false'].every(x => args.includes(x)));
      const state = json(release); state.isDraft = false; put(release, JSON.stringify(state)); break;
    }
    case 'delete-asset': rmSync(join(assets, args[3])); break;
    default: fail('unexpected release operation');
  }
}
function stable() {
  if (args[0] === 'api') {
    assert.ok(args.find(x => x.startsWith('repos/')).endsWith('/v0.1.0'));
    if (args.includes('-i')) status(existsSync(tag));
    assert.ok(existsSync(tag)); console.log(read(tag)); return;
  }
  assert.equal(args[0], 'release'); assert.equal(args[2], 'v0.1.0');
  switch (args[1]) {
    case 'view':
      if (!existsSync(release)) fail('release not found'); console.log(read(release)); break;
    case 'create': {
      assert.ok(!existsSync(release) && !existsSync(tag));
      assert.ok(args.includes('--draft') && !args.includes('--prerelease') && args.includes('--latest=false'));
      const files = args.slice(3, args.indexOf('--target'));
      const pointers = files.filter(path => basename(path) === 'latest.txt');
      assert.equal(pointers.length, 1); assert.equal(read(pointers[0]), 'stable-0.1.0-aaaaaaaaaaaa\n');
      put(release, JSON.stringify({ isDraft: true, isPrerelease: false, tagName: args[2], targetCommitish: option('--target'),
        assets: files.map(path => ({ name: basename(path), size: statSync(path).size })) })); break;
    }
    case 'edit': {
      assert.ok(args.includes('--draft=false') && args.includes('--latest=true'));
      const data = json(release); data.isDraft = false; put(release, JSON.stringify(data)); put(tag, data.targetCommitish); break;
    }
    default: fail('unexpected stable operation');
  }
}
if (process.env.RDC_FIXTURE_CHANNEL === 'stable') stable(); else nightly();
