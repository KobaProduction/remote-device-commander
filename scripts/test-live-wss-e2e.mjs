// Real native client/server, signed WSS and isolated TLS edge; Linux only.
import assert from 'node:assert/strict';
import { createServer as httpServer } from 'node:http';
import { createServer as tlsServer } from 'node:tls';
import { connect } from 'node:net';
import { randomBytes } from 'node:crypto';
import { mkdirSync, chmodSync, readFileSync, writeFileSync, copyFileSync, renameSync, readdirSync, statSync, existsSync, rmSync, realpathSync } from 'node:fs';
import { join, resolve, delimiter } from 'node:path';
import { ProcessFixture, isolatedEnv, command, run, waitFor, listen, close, freePort, request, read } from './live-fixture.mjs';

const ROOT = resolve(import.meta.dirname, '..');
const TARGET = process.env.CARGO_TARGET_DIR ? resolve(process.env.CARGO_TARGET_DIR) : null;
const SERVER = join(TARGET ?? join(ROOT, 'services/server/target'), 'debug/rdc-server');
const CLIENT = resolve(process.env.RDC_E2E_CLIENT_BINARY ?? join(TARGET ?? join(ROOT, 'services/client/target'), 'debug/rdc-client'));
const LEGACY = process.env.RDC_E2E_LEGACY_CLIENT_BINARY ? realpathSync(process.env.RDC_E2E_LEGACY_CLIENT_BINARY) : null;
const SERVICE = resolve(process.env.RDC_E2E_SERVICE_FILE ?? join(ROOT, 'services/client/packaging/linux/rdc-client.service'));
const bytes = path => readFileSync(path);
const put = (path, data) => writeFileSync(path, data);
const json = path => JSON.parse(read(path));
const decode = data => Buffer.from(data, 'base64');
const encode = data => Buffer.from(data).toString('base64');
const privateDir = path => mkdirSync(path, { mode: 0o700 });
const equalFile = (path, original) => assert.deepEqual(bytes(path), original);

function fixtureEnv() {
  const env = isolatedEnv();
  // Only the explicit receiver variables used by the companion telemetry fixture.
  for (const key of ['OTEL_EXPORTER_OTLP_ENDPOINT','OTEL_EXPORTER_OTLP_PROTOCOL']) {
    if (process.env[key] !== undefined) env[key] = process.env[key];
  }
  return env;
}
function makeHttp() {
  const waiting = new Map();
  function release(response) {
    clearTimeout(waiting.get(response)); waiting.delete(response);
    if (!response.destroyed) response.end('data: second\n\n');
  }
  const server = httpServer((req, res) => {
    if (req.url === '/health') { res.writeHead(200, { 'Content-Type': 'text/plain' }); res.end('rdc-e2e-http-ok'); }
    else if (req.url === '/events') {
      res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-store', Connection: 'close' });
      res.write('data: first\n\n');
      waiting.set(res, setTimeout(() => release(res), 6000));
      res.on('close', () => { clearTimeout(waiting.get(res)); waiting.delete(res); });
    } else { res.writeHead(404); res.end(); }
  });
  return { server, release: () => { for (const response of waiting.keys()) release(response); },
    cleanup: () => { for (const response of waiting.keys()) { clearTimeout(waiting.get(response)); response.destroy(); } } };
}
function makeEdge(root, backendPort) {
  const sockets = new Set();
  const server = tlsServer({ key: bytes(join(root,'server.key')), cert: bytes(join(root,'server.pem')), minVersion: 'TLSv1.3' }, incoming => {
    const backend = connect({ host: '127.0.0.1', port: backendPort });
    sockets.add(incoming); sockets.add(backend);
    const cleanup = () => { incoming.destroy(); backend.destroy(); sockets.delete(incoming); sockets.delete(backend); };
    incoming.on('error', cleanup); backend.on('error', cleanup);
    incoming.on('close', cleanup); backend.on('close', cleanup);
    incoming.pipe(backend); backend.pipe(incoming);
  });
  return { server, cleanup: () => { for (const socket of sockets) socket.destroy(); } };
}
async function certificates(root, env) {
  const openssl = (label, args) => command(label, 'openssl', args, { cwd: root, env });
  for (const name of ['ca','server']) await openssl(name + ' P-256', ['genpkey','-algorithm','EC','-pkeyopt','ec_paramgen_curve:P-256','-out',name + '.key']);
  await openssl('root CA', ['req','-x509','-new','-sha256','-days','15','-key','ca.key','-out','ca.pem','-subj','/CN=RDC E2E Test CA','-addext','basicConstraints=critical,CA:TRUE','-addext','keyUsage=critical,keyCertSign,cRLSign,digitalSignature']);
  await openssl('server CSR', ['req','-new','-sha256','-key','server.key','-out','server.csr','-subj','/CN=localhost']);
  put(join(root,'server.ext'), 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\n');
  await openssl('server TLS certificate', ['x509','-req','-in','server.csr','-CA','ca.pem','-CAkey','ca.key','-CAcreateserial','-out','server.pem','-days','15','-sha256','-extfile','server.ext']);
}
function serviceLaunch(root, state, config) {
  const entries = Object.fromEntries(read(SERVICE).split('\n').filter(line => !line.startsWith('#') && line.includes('='))
    .map(line => [line.slice(0,line.indexOf('=')), line.slice(line.indexOf('=')+1)]));
  const substitution = {
    '/usr/bin/rdc-client': CLIENT, '/var/lib/rdc-client': state,
    '/var/lib/rdc-client/device.json': join(state,'device.json'),
    '/etc/rdc-client/device.env': config, '/var/lib/rdc-client/files': join(state,'files'),
  };
  // Current tracked service uses unquoted literal paths and no shell syntax.
  const source = entries.ExecStart;
  assert.ok(source && /^[A-Za-z0-9._/ -]+$/.test(source), 'Unexpected service ExecStart syntax');
  const args = source.trim().split(/\s+/).map(value => substitution[value] ?? value);
  assert.equal(args[0], CLIENT); assert.equal(entries.User,'root'); assert.equal(entries.Group,'root');
  assert.equal(entries.NoNewPrivileges ?? 'false','false');
  assert.equal(args[args.indexOf('--file-root')+1], '/');
  assert.equal(entries.WorkingDirectory,'/var/lib/rdc-client/files');
  return { executable: args[0], args: [...args.slice(1),'--ca-cert',join(root,'ca.pem')], cwd: substitution[entries.WorkingDirectory] };
}
function mcpPayload(name, arguments_) {
  return { jsonrpc:'2.0', id:42, method:'tools/call', params:{ name, arguments:arguments_,
    _meta:{ 'io.modelcontextprotocol/protocolVersion':'2026-07-28', 'io.modelcontextprotocol/clientCapabilities':{} } } };
}
class Scenario {
  constructor(fixture, mgmt, wss, mcp, tlsPort, ssePort, http, env) {
    Object.assign(this,{ fixture, root:fixture.root, mgmt,wss,mcp,tlsPort,ssePort,http,env });
    this.origin = 'http://127.0.0.1:' + mgmt;
  }
  async server(label, args, env = this.env) {
    return command(label, SERVER, args, { env, cwd:ROOT });
  }
  async client(label, args, executable = CLIENT, cwd = this.work) {
    return command(label, executable,args,{env:this.clientEnv,cwd});
  }
  async clientResult(args, executable = CLIENT, cwd = this.work) {
    return run(executable,args,{env:this.clientEnv,cwd,timeout:15000});
  }
  async fetch(path, options = {}) { return request(this.origin+path,{ token:this.token,...options }); }
  async inventory() {
    const result = await this.fetch('/api/v1/devices');
    assert.equal(result.status,200);
    return JSON.parse(result.body).items.find(item => item.device_uuid === this.device);
  }
  async online(record, proxy, label, timeout=27000) {
    await waitFor(label, async () => {
      this.fixture.running(record);
      const item = await this.inventory();
      return item?.connectivity === 'online' && item.capabilities?.http_proxy === proxy &&
        read(record.path).includes('connected http_proxy=' + (proxy ? 'on' : 'off'));
    }, timeout);
    console.log('PASS ' + label);
  }
  async offline() {
    await waitFor('device offline', async () => (await this.inventory())?.connectivity === 'offline',15000);
  }
  async rawTool(name, arguments_) {
    const result = await this.fetch('/mcp',{ method:'POST',payload:mcpPayload(name,{device_id:this.device,...arguments_}),
      headers:{'MCP-Protocol-Version':'2026-07-28','Mcp-Method':'tools/call','Mcp-Name':name},timeout:12000});
    assert.equal(result.status,200,name);
    return JSON.parse(result.body).result;
  }
  async tool(name, args={}) {
    const result = await this.rawTool(name,args);
    assert.ok(!result.isError,name + ' failed: ' + JSON.stringify(result));
    return JSON.parse(result.content[0].text);
  }
  async finish(page) {
    let output = page.text ?? '';
    const deadline = performance.now() + 8000;
    while (performance.now() < deadline) {
      if (page.output_complete === true && !page.more_output) return { page, output };
      page = await this.tool('read_process_output',{sid:page.sid,cursor:page.next_cursor,timeout_ms:500});
      output += page.text ?? '';
    }
    throw new Error('Terminal did not finish and drain output');
  }
  async terminal(command, expected) {
    const {page,output} = await this.finish(await this.tool('start_process',{command,timeout_ms:500}));
    assert.equal(page.exit_code,0); assert.equal(output.trim(),expected);
  }
  async download(path, expected) {
    const result = await this.tool('download_file',{path,max_bytes:Math.max(100,expected.length)});
    assert.deepEqual(decode(result.data_base64),expected);
  }
  async upload(path,data) { await this.tool('upload_file',{path,data_base64:encode(data),overwrite:false}); }
  async prepare() {
    const root=this.root, work=join(root,'client-work'), home=join(root,'user-state'), bin=join(root,'path-bin');
    privateDir(work); privateDir(bin);
    const pathClient=join(bin,'rdc-client'); copyFileSync(CLIENT,pathClient); chmodSync(pathClient,0o755);
    Object.assign(this,{work,profile:join(home,'rdc-client'),clientEnv:{...this.env,XDG_DATA_HOME:home,PATH:bin+delimiter+this.env.PATH}});
    const first = await this.clientResult(['--init','--server','https://localhost:'+this.tlsPort]);
    assert.equal(first.status,0); assert.match(first.stderr,/generated P-256/); assert.match(first.stderr,/No server connection was requested/);
    const file=join(this.profile,'device.json'), data=json(file);
    assert.match(data.device_uuid,/^[a-f0-9-]{36}$/); this.device=data.device_uuid;
    assert.equal(data.server,'wss://localhost:'+this.tlsPort+'/device/v1/connect');
    assert.equal(data.version,1); assert.equal(data.file_root,null);
    assert.equal(statSync(this.profile).mode&0o777,0o700); assert.equal(statSync(file).mode&0o777,0o600);
    assert.ok(['device.env','device.key','device.csr','files'].every(name=>!existsSync(join(this.profile,name))));
    assert.ok(decode(data.private_key_base64).toString().startsWith('-----BEGIN PRIVATE KEY-----'));
    const csr=join(root,'public-request.csr'); put(csr,decode(data.csr_base64));
    const info=JSON.parse(await this.client('native system information',['--info']));
    assert.ok(info.os==='linux' && info.binary_architecture && info.logical_cpus && info.memory_bytes);
    this.env={...this.env,RDC_ENCRYPTION_KEY:randomBytes(32).toString('hex'),RDC_DATABASE_URL:'sqlite://'+join(root,'registry.db')+'?mode=rwc',RDC_OPERATOR_SUBJECT:'e2e-operator'};
    this.token=(await this.server('derive isolated local API subkey',['local-api-token'])).trim();
    assert.equal(this.token.length,43);
    await this.server('SQLite signed CSR enrollment',['enroll','--device-uuid',this.device,'--csr',csr,'--label','e2e-loopback-device','--os','linux','--architecture','x86_64']);
    await this.server('approve device public key',['approve','--device-uuid',this.device,'--csr',csr]);
    this.grant=['grant-access','--device-uuid',this.device,'--issuer','rdc-local','--subject','api'];
    await this.server('grant principal device access',this.grant);
    this.fixture.start('rdc-server',SERVER,['serve','--bind','127.0.0.1:'+this.mgmt],{cwd:ROOT,env:{...this.env,RDC_DEVICE_WSS_BIND:'127.0.0.1:'+this.wss}});
    const upstream={...this.env,RDC_ENCRYPTION_KEY:randomBytes(32).toString('hex')};
    this.upstreamToken=(await this.server('derive independent upstream subkey',['local-api-token'],upstream)).trim();
    this.fixture.start('mcp-server',SERVER,['serve','--bind','127.0.0.1:'+this.mcp,'--ephemeral'],{cwd:ROOT,env:upstream});
    for (const [port,token] of [[this.mgmt,this.token],[this.mcp,this.upstreamToken]]) {
      await waitFor('HTTP listener '+port,async()=> {
        try { return (await request('http://127.0.0.1:'+port+'/api/v1/devices',{token,timeout:2000})).status===200; }
        catch {return false;}
      });
    }
    this.cli=this.fixture.start('rdc-client','rdc-client',['--ca-cert',join(root,'ca.pem'),'--enable-http-proxy'],{env:this.clientEnv,cwd:work});
    await this.online(this.cli,true,'signed control WSS and native PATH client');
    const duplicate=await this.clientResult(['--data-dir',this.profile,'--ca-cert',join(root,'ca.pem'),'--once']);
    assert.notEqual(duplicate.status,0); assert.match(duplicate.stderr,/ResourceExhausted/);
    await this.terminal('pwd',work);
    const payload=Buffer.from([114,100,99,45,102,105,120,116,117,114,101,0,255]);
    await this.upload('cwd-fixture.bin',payload); equalFile(join(work,'cwd-fixture.bin'),payload);
    await this.download('cwd-fixture.bin',payload);
    console.log('PASS native first-run identity, cross-process profile lock, cwd and binary file transfer');
  }
  async fileConflictChecks() {
    const path='cwd-fixture.bin', original=bytes(join(this.work,path));
    const replacement=Buffer.from([0,255,42,128,17,0]);
    const conflict=await this.rawTool('upload_file',{path,data_base64:encode(replacement),overwrite:false});
    assert.equal(conflict.isError,true);
    assert.equal(conflict.content[0].text,'TRANSFER_CONFLICT');
    equalFile(join(this.work,path),original);
    await this.download(path,original);
    assert.equal((await this.inventory()).connectivity,'online');
    const invalid=await this.rawTool('upload_file',{path:'../forbidden.bin',data_base64:encode(replacement),overwrite:false});
    assert.equal(invalid.isError,true);
    assert.equal(invalid.content[0].text,'INVALID_ARGUMENT');
    const written=await this.tool('upload_file',{path,data_base64:encode(replacement),overwrite:true});
    assert.equal(written.published,true);
    equalFile(join(this.work,path),replacement);
    await this.download(path,replacement);
    console.log('PASS typed file conflict and invalid path, no-clobber integrity, explicit overwrite and unchanged route');
  }
  async terminalChecks() {
    let page=await this.tool('start_process',{command:"timeout --foreground 8 /bin/sh -c 'printf READY; read line; printf \"RESULT:%s\\n\" \"$line\"; exit 7'",timeout_ms:1000});
    assert.equal(page.device_id,this.device); assert.equal(page.state,'running');
    page=await this.tool('interact_with_process',{sid:page.sid,input:'fixture-message\n',cursor:page.next_cursor,timeout_ms:1000});
    assert.equal(page.input_accepted,true);
    const interactive=await this.finish(page);
    assert.equal(interactive.page.exit_code,7); assert.ok(interactive.output.includes('RESULT:fixture-message'));
    assert.ok(!existsSync('/proc/'+interactive.page.os_pid));
    for (let i=0;i<140;i++) {
      const expected='RDC_SLOT_'+i, result=await this.finish(await this.tool('start_process',{command:'printf '+expected,timeout_ms:500}));
      assert.equal(result.page.exit_code,0); assert.equal(result.output,expected); assert.ok(!existsSync('/proc/'+result.page.os_pid));
    }
    const result=await this.finish(await this.tool('start_process',{command:"printf 'Привет\\nвторая строка\\n'",timeout_ms:500}));
    const sid=result.page.sid, args={sid,cursor:'0',max_bytes:5};
    page=await this.tool('read_process_output',args);
    assert.deepEqual(page,await this.tool('read_process_output',args));
    let text=page.text;
    while(page.more_output) {
      const previous=page.next_cursor; page=await this.tool('read_process_output',{sid,cursor:previous,max_bytes:5});
      assert.notEqual(page.next_cursor,previous); text+=page.text;
    }
    assert.equal(text.replaceAll('\r',''),'Привет\nвторая строка\n');
    assert.equal((await this.tool('read_process_output',{sid,tail_lines:1})).text.replaceAll('\r',''),'вторая строка\n');
    const first=await this.tool('start_process',{command:'exec sleep 8',timeout_ms:0}), second=await this.tool('start_process',{command:'exec sleep 8',timeout_ms:0});
    assert.notEqual(first.sid,second.sid);
    await this.tool('force_terminate',{sid:first.sid});
    assert.equal((await this.finish(await this.tool('read_process_output',{sid:first.sid}))).page.state,'terminated');
    assert.equal((await this.tool('read_process_output',{sid:second.sid})).state,'running');
    await this.tool('force_terminate',{sid:second.sid});
    assert.equal((await this.finish(await this.tool('read_process_output',{sid:second.sid}))).page.state,'terminated');
    const sessions=(await this.tool('list_sessions')).sessions;
    assert.ok(sessions.length<=8 && sessions.every(s=>s.state!=='running'));
    await waitFor('server-processed control result count', () => {
      const counts=[...read(this.cli.path).matchAll(/calls=(\d+)  handled=(\d+)  queued=(\d+)  sent=(\d+)  server=(\d+)  failed=(\d+)/g)].at(-1);
      return counts && Number(counts[1])>140 && counts[1]===counts[2] && counts[2]===counts[3] && counts[3]===counts[4] && counts[4]===counts[5];
    },20000);
    assert.doesNotMatch(read(this.cli.path),/RDC_SLOT_|fixture-message|\[command\]/);
    console.log('PASS default console counters, actual server receipts and payload-free summary');
    console.log('PASS interactive input/exit, 140 sequential commands/reaping, UTF-8 cursors, independent readers and parallel termination');
  }
  get gateway() { return '/devices/'+this.device; }
  async health() {
    const result=await this.fetch(this.gateway+'/'+this.ssePort+'/http/health',{timeout:5000});
    assert.equal(result.status,200); assert.equal(result.body.toString(),'rdc-e2e-http-ok');
  }
  async sse() {
    const response=await fetch(this.origin+this.gateway+'/'+this.ssePort+'/http/events',{
      headers:{Authorization:'Bearer '+this.token,Accept:'text/event-stream'},signal:AbortSignal.timeout(12000)});
    assert.equal(response.status,200); assert.equal(response.headers.get('content-type'),'text/event-stream');
    const reader=response.body.getReader(); let buffered=Buffer.alloc(0);
    async function readExactly(n) {
      try {
        while(buffered.length<n) {
          const {done,value}=await reader.read(); if(done)break;
          buffered=Buffer.concat([buffered,Buffer.from(value)]);
        }
      } catch(error) {
        if(error.name==='TypeError' && buffered.length>0) throw new Error('SSE closed after delivering partial data', {cause:error});
        throw error;
      }
      const result=buffered.subarray(0,n); buffered=buffered.subarray(result.length); return result.toString();
    }
    return {readExactly, cancel:()=>reader.cancel().catch(()=>{})};
  }
  async proxyChecks() {
    await this.health();
    const deps=join(TARGET??join(ROOT,'target'),'debug/deps');
    const sdk=readdirSync(deps).filter(name=>/^mcp_smoke-[a-f0-9]+$/.test(name))
      .map(name=>join(deps,name)).sort((a,b)=>statSync(b).mtimeMs-statSync(a).mtimeMs)[0];
    assert.ok(sdk,'Official rmcp SDK fixture missing');
    const murl=this.origin+this.gateway+'/'+this.mcp+'/mcp';
    await command('official rmcp SDK through both WSS channels',sdk,
      ['--ignored','--exact','sdk_gateway::official_sdk_reaches_real_client_through_both_wss_channels','--nocapture'],
      {env:{...this.env,RDC_E2E_GATEWAY_URL:murl,RDC_E2E_GATEWAY_TOKEN:this.token,RDC_E2E_TARGET_TOKEN:this.upstreamToken},cwd:ROOT});
    const denied=await request(murl,{token:this.token,method:'POST',payload:{jsonrpc:'2.0',id:7,method:'tools/list',params:{}},timeout:15000});
    assert.equal(denied.status,401);
    const first='data: first\n\n', second='data: second\n\n';
    const stream=await this.sse();
    try {
      assert.equal(await stream.readExactly(first.length),first);
      const before=performance.now(); await this.health(); assert.ok(performance.now()-before<5000);
      this.http.release(); assert.equal(await stream.readExactly(second.length),second);
    } finally {await stream.cancel();}
    await this.health();
    const revoked=await this.sse();
    try {
      assert.equal(await revoked.readExactly(first.length),first);
      await this.server('withdraw fixture grant',[...this.grant,'--revoke']);
      await this.server('reissue fixture grant',this.grant);
      this.http.release();
      let remaining='';
      try { remaining=await revoked.readExactly(second.length); }
      catch(error) { if(error.name!=='TypeError')throw error; }
      assert.equal(remaining,'','Old SSE delivered data under replacement grant');
    } finally {await revoked.cancel();}
    await this.health();
    console.log('PASS HTTP and official MCP, distinct upstream auth, concurrent SSE/HTTP, grant cancellation and reuse');
  }
  async portableLifecycle() {
    const root=this.root, document=join(this.profile,'device.json'), original=bytes(document);
    assert.match(await this.client('inspect running client',['--status']),/runtime_lock=held/);
    const denied=await this.clientResult(['--logout']); assert.notEqual(denied.status,0); assert.match(denied.stderr,/ResourceExhausted/); equalFile(document,original);
    await this.fixture.stop(this.cli); await this.offline();
    assert.match(await this.client('pause stopped profile',['--logout']),/connection_intent=paused/);
    const paused=bytes(document); assert.deepEqual(JSON.parse(paused),{...JSON.parse(original),connection_paused:true});
    await this.client('paused launch exits',[]); await this.offline(); equalFile(document,paused);
    const portable=join(root,'portable'); privateDir(portable);
    const portableBinary=join(portable,'rdc-client'), profile=join(portable,'rdc-data');
    copyFileSync(CLIENT,portableBinary); chmodSync(portableBinary,0o755); renameSync(this.profile,profile);
    assert.match(await this.client('inspect moved portable profile',['--portable','--status'],portableBinary),/connection_intent=paused/);
    await this.client('paused portable launch',['--portable'],portableBinary);
    assert.match(await this.client('resume same identity',['--portable','--resume'],portableBinary),/connection_intent=enabled/);
    equalFile(join(profile,'device.json'),original);
    const off=this.fixture.start('rdc-client-proxy-disabled',portableBinary,['--portable','--verbose','--ca-cert',join(root,'ca.pem')],{cwd:portable,env:this.clientEnv});
    await this.online(off,false,'portable reconnect with proxy disabled',22000);
    assert.equal((await this.fetch(this.gateway+'/'+this.ssePort+'/http/health')).status,409);
    await this.terminal('printf rdc-verbose-fixture','rdc-verbose-fixture');
    await waitFor('verbose command and result',()=>/\[command\][\s\S]*printf rdc-verbose-fixture\n\n[\s\S]*\[result\][\s\S]*rdc-verbose-fixture/.test(read(off.path)),10000);
    console.log('PASS verbose local command and terminal result');
    await this.fixture.stop(off); await this.offline();
    this.serviceState=join(root,'service-state'); renameSync(profile,this.serviceState);
    const identity=json(join(this.serviceState,'device.json')), key=decode(identity.private_key_base64);
    const external=join(root,'etc-service'); privateDir(external);
    this.legacyConfig=join(external,'device.env');
    put(this.legacyConfig,'RDC_SERVER='+identity.server+'\nRDC_DEVICE_UUID='+identity.device_uuid+'\n'); chmodSync(this.legacyConfig,0o640);
    put(join(this.serviceState,'device.key'),key); chmodSync(join(this.serviceState,'device.key'),0o600);
    rmSync(join(this.serviceState,'device.json'));
    this.serviceFiles=join(this.serviceState,'files'); privateDir(this.serviceFiles); put(join(this.serviceFiles,'keep.txt'),'legacy-user-content');
    this.legacyBytes=bytes(this.legacyConfig); this.legacyKey=key;
  }
  async legacyRuntime() {
    if(!LEGACY)return;
    assert.notDeepEqual(bytes(LEGACY),bytes(CLIENT));
    const old=this.fixture.start('rdc-client-legacy',LEGACY,['--data-dir',this.serviceState,'--config',this.legacyConfig,'--ca-cert',join(this.root,'ca.pem')],{env:this.clientEnv,cwd:this.serviceState});
    await this.online(old,false,'actual historical service runtime',25000);
    await this.terminal('printf old-runtime-ok','old-runtime-ok');
    await this.download('keep.txt',Buffer.from('legacy-user-content'));
    this.oldPayload=Buffer.from([111,108,100,45,114,117,110,116,105,109,101,0,255]);
    await this.upload('old-runtime.bin',this.oldPayload); equalFile(join(this.serviceFiles,'old-runtime.bin'),this.oldPayload);
    await this.fixture.stop(old); await this.offline();
    assert.ok(!existsSync(join(this.serviceState,'device.json')));
    equalFile(join(this.serviceState,'device.key'),this.legacyKey); equalFile(this.legacyConfig,this.legacyBytes);
  }
  startService(label) {
    return this.fixture.start(label,this.service.executable,this.service.args,{env:this.clientEnv,cwd:this.service.cwd});
  }
  async serviceLifecycle() {
    await this.legacyRuntime();
    this.service=serviceLaunch(this.root,this.serviceState,this.legacyConfig);
    this.daemon=this.startService('rdc-client-service');
    await this.online(this.daemon,false,'actual packaged service startup and migration',25000);
    const document=join(this.serviceState,'device.json'), migrated=json(document);
    assert.equal(migrated.device_uuid,this.device); assert.deepEqual(decode(migrated.private_key_base64),this.legacyKey);
    assert.ok(!existsSync(join(this.serviceState,'device.key')) && existsSync(this.legacyConfig));
    assert.equal(migrated.legacy_provisioned,true); assert.equal(read(join(this.serviceFiles,'keep.txt')),'legacy-user-content');
    await this.terminal('pwd',this.serviceFiles);
    await this.download(join(this.serviceFiles,'keep.txt').slice(1),Buffer.from('legacy-user-content'));
    assert.doesNotMatch(read(this.daemon.path),/Verification code:|#confirm=/); equalFile(this.legacyConfig,this.legacyBytes);
    if(this.oldPayload) await this.download(join(this.serviceFiles,'old-runtime.bin').slice(1),this.oldPayload);
    this.legacyKey.fill(0);
    this.serviceDocument=document; this.beforeServicePause=bytes(document);
    await this.fixture.stop(this.daemon); await this.offline();
    const selector=['--data-dir',this.serviceState,'--config',document];
    await this.client('pause installed service',['--logout',...selector]);
    await this.client('paused packaged service invocation',this.service.args,this.service.executable,this.service.cwd);
    assert.deepEqual(json(document),{...JSON.parse(this.beforeServicePause),connection_paused:true});
    await this.client('resume installed service',['--resume',...selector]); equalFile(document,this.beforeServicePause);
    assert.equal(read(join(this.serviceFiles,'keep.txt')),'legacy-user-content');
    this.daemon=this.startService('rdc-client-service-resumed');
    await this.online(this.daemon,false,'resumed installed service',25000);
  }
  async adminLifecycle() {
    const oldGeneration=(await this.inventory()).connection_generation;
    await this.server('suspend live device',['suspend-device','--device-uuid',this.device]);
    const suspended=await this.inventory();
    assert.equal(suspended.enrollment_status,'suspended'); assert.equal(suspended.connectivity,'offline');
    assert.ok(Object.values(suspended.capabilities).every(value=>!value)); assert.equal(suspended.connection_generation,null);
    assert.equal((await this.rawTool('start_process',{command:'printf forbidden > suspended-command.txt'})).isError,true);
    assert.ok(!existsSync(join(this.serviceFiles,'suspended-command.txt')));
    await this.fixture.stop(this.daemon);
    const denied=await this.clientResult([...this.service.args,'--once'],this.service.executable,this.service.cwd);
    assert.notEqual(denied.status,0); assert.doesNotMatch(denied.stdout,/heartbeat=ok/);
    await this.server('resume suspended device',['resume-device','--device-uuid',this.device]);
    this.daemon=this.startService('rdc-client-admin-resumed');
    await this.online(this.daemon,false,'administrator resumed new route',25000);
    const current=await this.inventory();
    assert.equal(current.enrollment_status,'approved'); assert.ok(BigInt(current.connection_generation)>BigInt(oldGeneration));
    equalFile(this.serviceDocument,this.beforeServicePause); await this.terminal('printf admin-resume-ok','admin-resume-ok');
    await this.server('revoke registered device',['revoke-device','--device-uuid',this.device]); await this.offline();
    await this.fixture.stop(this.daemon);
    const revoked=await this.clientResult([...this.service.args,'--once'],this.service.executable,this.service.cwd);
    assert.notEqual(revoked.status,0); assert.doesNotMatch(revoked.stdout,/heartbeat=ok/); await this.offline();
    assert.notEqual((await run(SERVER,['resume-device','--device-uuid',this.device],{env:this.env,cwd:ROOT,timeout:10000})).status,0);
    console.log('PASS administrative suspension, denied dispatch/reconnect, resume generation and permanent revocation');
  }
}
async function main() {
  assert.equal(process.platform,'linux','Linux WSS fixture required');
  const fixture=new ProcessFixture('rdc-real-wss-e2e-'), env=fixtureEnv();
  let http,edge;
  try {
    await certificates(fixture.root,env);
    const mgmt=await freePort(), wss=await freePort(), mcp=await freePort();
    assert.equal(new Set([mgmt,wss,mcp]).size,3);
    http=makeHttp(); const sse=await listen(http.server);
    edge=makeEdge(fixture.root,wss); const tlsPort=await listen(edge.server);
    const scenario=new Scenario(fixture,mgmt,wss,mcp,tlsPort,sse,http,env);
    await scenario.prepare(); await scenario.fileConflictChecks(); await scenario.terminalChecks(); await scenario.proxyChecks();
    await scenario.portableLifecycle(); await scenario.serviceLifecycle(); await scenario.adminLifecycle();
    console.log('ALL LIVE E2E CHECKS PASSED');
  } catch(error) { fixture.logs(); throw error; }
  finally {
    http?.cleanup(); edge?.cleanup();
    if(http)await close(http.server); if(edge)await close(edge.server);
    await fixture.cleanup(); console.log('CLEANUP: isolated processes, listeners, secrets and SQLite removed');
  }
}
await main();
