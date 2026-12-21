// Actual isolated server and OTLP/HTTP JSON receiver. No production credentials.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { resolve, join } from 'node:path';
import { ProcessFixture, isolatedEnv, command, run, waitFor, listen, close, freePort, request, read, cargoDebugDirectories, mcpSmokeBinary } from './live-fixture.mjs';

const ROOT=resolve(import.meta.dirname,'..');
const SERVER=resolve(process.env.RDC_E2E_SERVER_BINARY??join(cargoDebugDirectories(join(ROOT,'services/server')).target,'rdc-server'));
const MARKER='rdc-fixture-private-command-not-for-telemetry';
const DEVICE='00000000-0000-4000-8000-000000000001';
const received=[];
function receiver(failing) {
  let attempted=false;
  const server=createServer(async(req,res)=>{
    try {
      const expected=Number(req.headers['content-length']);
      assert.ok(Number.isInteger(expected)&&expected>0&&expected<=2*1024*1024);
      const parts=[]; let size=0;
      for await(const part of req){ size+=part.length; assert.ok(size<=expected); parts.push(part); }
      assert.equal(size,expected);
      attempted=true;
      if(failing){res.writeHead(503,{'Content-Length':'0'});res.end();return;}
      received.push([req.url,JSON.parse(Buffer.concat(parts))]);
      res.writeHead(200,{'Content-Type':'application/json','Content-Length':'2'});res.end('{}');
    }catch(error){res.writeHead(400);res.end();console.error('OTLP receiver error:',error.message);}
  });
  return {server,attempted:()=>attempted};
}
async function call(origin,token,name,args){
  const result=await request(origin+'/mcp',{token,method:'POST',payload:{jsonrpc:'2.0',id:1,method:'tools/call',
    params:{name,arguments:args}},headers:{'MCP-Protocol-Version':'2025-11-25'},timeout:5000});
  assert.equal(result.status,200,name);const response=JSON.parse(result.body);
  assert.ok(response.result,name);return response.result;
}
async function isolatedServer(env,exercise,expectIncomplete=false){
  const fixture=new ProcessFixture('rdc-telemetry-');
  let server;
  try {
    const token=(await command('derive isolated telemetry subkey',SERVER,['local-api-token'],{env,cwd:fixture.root})).trim();
    const port=await freePort(), origin='http://127.0.0.1:'+port;
    server=fixture.start('server',SERVER,['serve','--bind','127.0.0.1:'+port,'--ephemeral'],{env,cwd:fixture.root});
    await waitFor('isolated telemetry server ready',async()=>{
      fixture.running(server);
      try{return (await request(origin+'/api/v1/devices',{timeout:1000})).status===401;}catch{return false;}
    },5000);
    await exercise(origin,token);
    await fixture.stop(server,15000);
    assert.equal(server.code,0,'Graceful server shutdown failed');
    assert.equal(read(server.path).includes('rdc-server: telemetry shutdown incomplete'),expectIncomplete,'Unexpected telemetry shutdown diagnosis');
    return token;
  }catch(error){fixture.logs();throw error;}
  finally{await fixture.cleanup();}
}
function* metricPoints(name){
  for(const [path,body] of received){
    if(path!=='/v1/metrics')continue;
    for(const resource of body.resourceMetrics??[])for(const scope of resource.scopeMetrics??[])for(const metric of scope.metrics??[]){
      if(metric.name!==name)continue;
      for(const point of (metric.sum??metric.histogram??{}).dataPoints??[]){
        const attrs=Object.fromEntries((point.attributes??[]).map(a=>[a.key,a.value.stringValue]));
        yield [attrs,point];
      }
    }
  }
}
function operations(){
  return new Set([...metricPoints('rdc.requests')].map(([a])=>[a.transport,a.operation,a.outcome].join('/')));
}
function requireOperations(expected){
  const observed=operations();
  for(const value of expected)assert.ok(observed.has(value),'Missing real operation metric: '+value);
}
function* spans(){
  for(const [path,body] of received)if(path==='/v1/traces')
    for(const resource of body.resourceSpans??[])for(const scope of resource.scopeSpans??[])yield* scope.spans??[];
}
function* logs(){
  for(const [path,body] of received)if(path==='/v1/logs')
    for(const resource of body.resourceLogs??[])for(const scope of resource.scopeLogs??[])yield* scope.logRecords??[];
}
function verify(token){
  requireOperations(['mcp/list_devices/ok','mcp/start_process/error','http/list_devices/denied','http/list_devices/ok']);
  const paths=new Set(received.map(([path])=>path));
  for(const path of ['/v1/traces','/v1/metrics','/v1/logs'])assert.ok(paths.has(path),'Missing signal: '+path);
  const exported=JSON.stringify(received);
  for(const value of [MARKER,token,DEVICE])assert.ok(!exported.includes(value),'Private fixture data exported');
  assert.ok(exported.includes('rdc.request.duration'),'Missing operation latency histogram');
  const traces=new Set([...spans()].filter(span=>span.name==='rdc.operation').map(span=>span.traceId));
  assert.ok([...logs()].some(log=>log.traceId&&traces.has(log.traceId)),'Missing correlated real spans/logs');
  console.log('PASS actual HTTP/MCP outcomes, metrics, latency, correlated trace/logs and redaction');
}
function verifyClientReports(){
  const reports=new Set([...metricPoints('rdc.client.command.reports')].map(([a])=>a.operation+'/'+a.outcome));
  for(const name of ['start_terminal','read_terminal','begin_upload','begin_download'])assert.ok(reports.has(name+'/ok'),'Missing client report: '+name);
  const durations=[...metricPoints('rdc.client.command.handler.duration')];
  assert.ok(durations.length&&durations.every(([,point])=>Number(point.count)>0));
  const index=new Map([...spans()].map(span=>[span.traceId+'/'+span.spanId,span]));
  const logIds=new Set([...logs()].filter(log=>log.body?.stringValue==='RDC client handler report received').map(log=>log.traceId+'/'+log.spanId));
  let correlated=false;
  for(const [identity,span] of index){
    if(span.name!=='rdc.device.command')continue;
    const attributes=Object.fromEntries((span.attributes??[]).map(a=>[a.key,a.value]));
    if(attributes.trace_context_echoed?.boolValue!==true)continue;
    const elapsed=Number(attributes.client_handler_duration_us.intValue);
    assert.ok(elapsed>=0&&elapsed<=30000000);
    if(index.get(span.traceId+'/'+span.parentSpanId)?.name==='rdc.operation'&&logIds.has(identity))correlated=true;
  }
  assert.ok(correlated,'No native handler report correlated to MCP/server trace and log');
  console.log('PASS native handler timing, bounded operation labels and echoed W3C context');
}
function verifyWss(){
  requireOperations(['wss/control_auth/ok','wss/control_attach/ok','wss/data_auth/ok','wss/data_attach/ok',
    'wss/control_auth/denied','mcp/start_process/ok','mcp/download_file/ok','mcp/upload_file/ok']);
  const events=new Set([...metricPoints('rdc.wss.channel.events')].map(([a])=>a.channel+'/'+a.event));
  for(const channel of ['control','data'])for(const event of ['connected','disconnected'])assert.ok(events.has(channel+'/'+event));
  const active=new Map();
  for(const [attrs,point] of metricPoints('rdc.wss.active_channels')){
    const current={time:BigInt(point.timeUnixNano),count:Number(point.asInt)};
    if(!active.has(attrs.channel)||current.time>=active.get(attrs.channel).time)active.set(attrs.channel,current);
  }
  assert.deepEqual(Object.fromEntries([...active].map(([key,value])=>[key,value.count])),{control:0,data:0});
  assert.ok([...metricPoints('rdc.wss.channel.duration')].length,'Missing channel lifetime');
  const exported=JSON.stringify(received);
  for(const value of ['fixture-message','rdc-e2e-http-ok','e2e-loopback-device'])assert.ok(!exported.includes(value));
  console.log('PASS actual WSS control/data lifecycle, denied admission, active counts, redaction');
  verifyClientReports();
}
async function runWss(env){
  assert.equal(process.platform,'linux');
  const client=resolve(process.env.RDC_E2E_CLIENT_BINARY??join(cargoDebugDirectories(join(ROOT,'services/client')).target,'remote-device-commander'));
  received.length=0;
  const result=await run(process.execPath,[join(ROOT,'scripts/test-live-wss-e2e.mjs')],{
    env:{...env,RDC_E2E_SERVER_BINARY:SERVER,RDC_E2E_CLIENT_BINARY:client,
      RDC_E2E_MCP_SMOKE_BINARY:resolve(process.env.RDC_E2E_MCP_SMOKE_BINARY??mcpSmokeBinary(join(ROOT,'services/server')))},
    cwd:ROOT,timeout:180000});
  assert.equal(result.status,0,result.stderr.slice(-5000));
  console.log(result.stdout.trim());verifyWss();
}
async function healthy(origin,token){
  assert.equal((await request(origin+'/api/v1/devices',{token})).status,200);
  assert.ok(!(await call(origin,token,'list_devices',{})).isError);
  assert.equal((await call(origin,token,'start_process',{device_id:DEVICE,command:MARKER})).isError,true);
}
async function outage(origin,token,collector){
  for(let i=0;i<140;i++)assert.ok(!(await call(origin,token,'list_devices',{})).isError);
  await waitFor('collector 503 actually exercised',()=>collector.attempted(),8000);
  assert.ok(!(await call(origin,token,'list_devices',{})).isError);
}
async function withCollector(failing,exercise){
  const collector=receiver(failing),port=await listen(collector.server);
  const env={...isolatedEnv(),RDC_ENCRYPTION_KEY:'42'.repeat(32),
    OTEL_EXPORTER_OTLP_ENDPOINT:'http://127.0.0.1:'+port,OTEL_EXPORTER_OTLP_PROTOCOL:'http/json'};
  try{await exercise(env,collector);}finally{await close(collector.server);}
}
await withCollector(false,async env=>{
  verify(await isolatedServer(env,healthy));
  if(process.env.RDC_E2E_TELEMETRY_WSS==='1')await runWss(env);
});
await withCollector(true,async(env,collector)=>{
  await isolatedServer(env,(origin,token)=>outage(origin,token,collector),true);
  console.log('PASS 141 authenticated MCP calls and bounded graceful shutdown during OTLP 503 outage');
});
