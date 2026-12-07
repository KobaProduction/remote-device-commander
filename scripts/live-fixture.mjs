// Shared isolated host fixture utilities; no network access beyond explicitly created loopback listeners.
import assert from 'node:assert/strict';
import { execFile, execFileSync, spawn } from 'node:child_process';
import { closeSync, openSync, readFileSync, mkdtempSync, rmSync, readdirSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createServer } from 'node:net';
import { setTimeout as sleep } from 'node:timers/promises';

export const read = path => readFileSync(path, 'utf8');
export function cargoDebugDirectories(workspace, env = process.env) {
  const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--locked', '--no-deps', '--format-version', '1'], {
    cwd: workspace, env, encoding: 'utf8', timeout: 30000,
  }));
  assert.ok(metadata.target_directory, 'Cargo metadata missing target directory');
  const debug = directory => join(directory, env.CARGO_BUILD_TARGET ?? '', 'debug');
  return {
    target: debug(metadata.target_directory),
    build: debug(metadata.build_directory ?? metadata.target_directory),
  };
}
export function mcpSmokeBinary(workspace, env = process.env) {
  const deps = join(cargoDebugDirectories(workspace, env).build, 'deps');
  const executable = readdirSync(deps).filter(name => /^mcp_smoke-[a-f0-9]+$/.test(name))
    .map(name => join(deps, name)).sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)[0];
  assert.ok(executable, 'Official rmcp SDK fixture missing');
  return executable;
}
export function isolatedEnv(source = process.env) {
  const keys = ['PATH','HOME','USER','LOGNAME','LANG','LC_ALL','SYSTEMROOT','WINDIR','TMP','TEMP','TMPDIR'];
  return Object.fromEntries(keys.filter(key => source[key] !== undefined).map(key => [key, source[key]]));
}
export function run(executable, args, { env, cwd, timeout = 65000 } = {}) {
  return new Promise((resolve, reject) => {
    const child = execFile(executable, args, { env, cwd, timeout, maxBuffer: 2 * 1024 * 1024, encoding: 'utf8' },
      (error, stdout, stderr) => {
        if (error && typeof error.code !== 'number') { reject(error); return; }
        resolve({ status: error ? error.code : 0, stdout, stderr });
      });
    child.stdin?.end();
  });
}
export async function command(label, executable, args, options) {
  const result = await run(executable, args, options);
  assert.equal(result.status, 0, label + ': ' + result.stderr.slice(-1800));
  console.log('PASS ' + label);
  return result.stdout;
}
export async function waitFor(label, check, milliseconds = 30000) {
  const deadline = performance.now() + milliseconds;
  while (performance.now() < deadline) {
    if (await check()) return;
    await sleep(250);
  }
  throw new Error('Timeout: ' + label);
}
export function listen(server, port = 0) {
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(port, '127.0.0.1', () => {
      server.off('error', reject); resolve(server.address().port);
    });
  });
}
export function close(server) {
  return new Promise(resolve => {
    server.close(() => resolve());
    server.closeAllConnections?.();
  });
}
export async function freePort() {
  const server = createServer(), port = await listen(server);
  await close(server); return port;
}
export class ProcessFixture {
  constructor(prefix) {
    this.root = mkdtempSync(join(tmpdir(), prefix));
    this.children = [];
  }
  start(label, executable, args, options) {
    const path = join(this.root, label + '.log'), fd = openSync(path, 'w', 0o600);
    let child;
    try {
      child = spawn(executable, args, { ...options, detached: process.platform !== 'win32',
        stdio: ['ignore', fd, fd] });
    } finally { closeSync(fd); }
    const record = { label, path, child, exited: false, code: null };
    record.done = new Promise(resolve => {
      child.once('error', error => { record.error = error; record.exited = true; resolve(); });
      child.once('exit', (code, signal) => { record.exited = true; record.code = code; record.signal = signal; resolve(); });
    });
    this.children.push(record);
    return record;
  }
  running(record) {
    if (record.error) throw record.error;
    assert.ok(!record.exited, record.label + ' exited unexpectedly: ' + read(record.path).slice(-1800));
  }
  signal(record, signal) {
    if (record.exited || !record.child.pid) return;
    if (process.platform === 'win32') record.child.kill(signal);
    else {
      try { process.kill(-record.child.pid, signal); }
      catch (error) { if (error.code !== 'ESRCH') throw error; }
    }
  }
  async stop(record, timeout = 6000) {
    if (!record.exited) {
      this.signal(record, 'SIGTERM');
      const timer = AbortSignal.timeout(timeout);
      await Promise.race([record.done, new Promise(resolve => timer.addEventListener('abort', resolve, { once: true }))]);
      if (!record.exited) {
        this.signal(record, 'SIGKILL');
        await record.done;
        throw new Error(record.label + ' did not stop gracefully');
      }
    }
    if (record.error) throw record.error;
  }
  logs() {
    for (const record of this.children) {
      console.error('LOG ' + record.label + ':\n' + read(record.path).slice(-2800));
    }
  }
  async cleanup() {
    const errors = [];
    for (const record of [...this.children].reverse()) {
      try { await this.stop(record); } catch (error) { errors.push(error); }
    }
    rmSync(this.root, { recursive: true, force: true });
    if (errors.length) throw new AggregateError(errors, 'Fixture process cleanup failed');
  }
}
export async function request(url, { token, method = 'GET', payload, headers = {}, timeout = 8000 } = {}) {
  const outgoing = { ...headers };
  if (token) outgoing.Authorization = 'Bearer ' + token;
  if (payload !== undefined) {
    outgoing['Content-Type'] = 'application/json';
    outgoing.Accept = 'application/json, text/event-stream';
  }
  const response = await fetch(url, { method, headers: outgoing,
    body: payload === undefined ? undefined : JSON.stringify(payload),
    signal: AbortSignal.timeout(timeout) });
  const reader = response.body?.getReader();
  const parts = []; let size = 0;
  if (reader) {
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        size += value.byteLength;
        assert.ok(size <= 1200000, 'Fixture response exceeds bounded size');
        parts.push(Buffer.from(value));
      }
    } finally { await reader.cancel().catch(() => {}); }
  }
  return { status: response.status, headers: response.headers, body: Buffer.concat(parts) };
}
