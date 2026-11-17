#!/usr/bin/env python3
"""Ephemeral black-box RDC integration: actual binaries, SQLite, real TLS/WSS, MCP, HTTP/SSE."""
import json, os, secrets, signal, socket, subprocess, sys, tempfile, threading, time, urllib.request, urllib.error
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT=Path(__file__).resolve().parent.parent
TARGET=os.environ.get('CARGO_TARGET_DIR')
SERVER=(Path(TARGET) if TARGET else ROOT/'services/server/target')/'debug/rdc-server'
CLIENT=(Path(TARGET) if TARGET else ROOT/'services/client/target')/'debug/rdc-client'
TEMPDIR=tempfile.TemporaryDirectory(prefix='rdc-real-wss-e2e-')
P=Path(TEMPDIR.name)
procs=[]
DEV='5d4d04a2-90be-4c5c-ab80-517e4d3bcdfa'
GATEWAY_TOKEN=secrets.token_urlsafe(42)
UPSTREAM_TOKEN=secrets.token_urlsafe(42)
HTTP=ThreadingHTTPServer
SSE_RELEASE=threading.Event()
PORTS=[]
def port():
    s=socket.socket();s.bind(('127.0.0.1',0));p=s.getsockname()[1];s.close();PORTS.append(p);return p
MGMT,WSS,GRPC,MCP,SSE=[port() for _ in range(5)]

class Handler(BaseHTTPRequestHandler):
    protocol_version='HTTP/1.1'
    def log_message(self,*args): pass
    def do_GET(self):
        if self.path=='/health':
            content=b'rdc-e2e-http-ok'
            self.send_response(200);self.send_header('Content-Type','text/plain');self.send_header('Content-Length',str(len(content)));self.end_headers();self.wfile.write(content)
        elif self.path=='/events':
            self.send_response(200);self.send_header('Content-Type','text/event-stream');self.send_header('Cache-Control','no-store');self.send_header('Connection','close');self.end_headers()
            self.wfile.write(b'data: first\n\n');self.wfile.flush();SSE_RELEASE.wait(timeout=6)
            try:self.wfile.write(b'data: second\n\n');self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError):pass
        else:
            self.send_response(404);self.send_header('Content-Length','0');self.end_headers()

def cmd(label,args,env=None):
    cp=subprocess.run(args,env=env,cwd=ROOT,text=True,stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=65)
    if cp.returncode:
        print(f'FAILED {label} return={cp.returncode}; stderr={cp.stderr[-1800:]}',flush=True)
        raise RuntimeError(label)
    print(f'PASS {label}',flush=True)
    return cp.stdout

def spawned(label,args,env):
    log=open(P/(label+'.log'),'w')
    proc=subprocess.Popen(args,env=env,cwd=ROOT,stdout=log,stderr=subprocess.STDOUT,start_new_session=True)
    procs.append((label,proc,log))
    return proc

def fetch(url,token=None,method='GET',data=None,extra=None,timeout=8):
    headers=extra or {}
    if token: headers['Authorization']='Bearer '+token
    if data is not None:
        headers['Content-Type']='application/json'
        headers['Accept']='application/json, text/event-stream'
        headers['MCP-Protocol-Version']='2026-07-28'
        headers['Mcp-Method']='tools/list'
    req=urllib.request.Request(url,headers=headers,data=data,method=method)
    try:
        with urllib.request.urlopen(req,timeout=timeout) as resp:
            return resp.status,resp.read(1_200_000),dict(resp.headers)
    except urllib.error.HTTPError as e:
        return e.code,e.read(100_000),dict(e.headers)

def wait_started(url,token,deadline=30):
    limit=time.monotonic()+deadline
    while time.monotonic()<limit:
        try:
            status,body,_=fetch(url,token=token,timeout=2)
            if status==200:return body
        except (OSError,TimeoutError):pass
        time.sleep(0.25)
    raise RuntimeError(f'timeout waiting for HTTP listener: {url}')

try:
    print('START real RFC-compatible local mTLS/WSS + SQLite fixture; no Docker, no Serena',flush=True)
    for basename in ['ca','server','device']:
        cmd(basename+'-p256',['openssl','genpkey','-algorithm','EC','-pkeyopt','ec_paramgen_curve:P-256','-out',str(P/(basename+'.key'))])
    cmd('root CA',['openssl','req','-x509','-new','-sha256','-days','15','-key',str(P/'ca.key'),'-out',str(P/'ca.pem'),'-subj','/CN=RDC E2E Test CA','-addext','basicConstraints=critical,CA:TRUE','-addext','keyUsage=critical,keyCertSign,cRLSign,digitalSignature'])
    cmd('server CSR',['openssl','req','-new','-sha256','-key',str(P/'server.key'),'-out',str(P/'server.csr'),'-subj','/CN=localhost'])
    (P/'server.ext').write_text('basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\n')
    cmd('server TLS certificate',['openssl','x509','-req','-in',str(P/'server.csr'),'-CA',str(P/'ca.pem'),'-CAkey',str(P/'ca.key'),'-CAcreateserial','-out',str(P/'server.pem'),'-days','15','-sha256','-extfile',str(P/'server.ext')])
    cmd('device CSR',['openssl','req','-new','-sha256','-key',str(P/'device.key'),'-out',str(P/'device.csr'),'-subj','/CN=RDC e2e device'])
    env=os.environ.copy()
    # Never inherit the removed issuer/subject settings from the operator shell.
    env.pop('RDC_SERVICE_ISSUER', None)
    env.pop('RDC_SERVICE_SUBJECT', None)
    env['RDC_DATABASE_URL']=f'sqlite://{P}/registry.db?mode=rwc'
    env['RDC_OPERATOR_SUBJECT']='e2e-operator'
    cmd('SQLite signed CSR enrollment',[str(SERVER),'enroll','--device-uuid',DEV,'--csr',str(P/'device.csr'),'--label','e2e-loopback-device','--os','linux','--architecture','x86_64'],env)
    cmd('approve device and issue clientAuth-only certificate',[str(SERVER),'approve','--device-uuid',DEV,'--csr',str(P/'device.csr'),'--ca-cert',str(P/'ca.pem'),'--ca-key',str(P/'ca.key'),'--output',str(P/'device.pem')],env)
    cmd('grant principal access to device',[str(SERVER),'grant-access','--device-uuid',DEV,'--issuer','rdc-internal','--subject','service'],env)
    service=env.copy(); service.update({'RDC_SERVICE_TOKEN':GATEWAY_TOKEN,'RDC_DEVICE_WSS_BIND':f'127.0.0.1:{WSS}','RDC_DEVICE_GRPC_BIND':f'127.0.0.1:{GRPC}','RDC_TLS_CERT_FILE':str(P/'server.pem'),'RDC_TLS_KEY_FILE':str(P/'server.key'),'RDC_DEVICE_CA_FILE':str(P/'ca.pem')})
    spawned('rdc-server',[str(SERVER),'serve','--bind',f'127.0.0.1:{MGMT}','--trusted-service'],service)
    upstream=env.copy();upstream.update({'RDC_SERVICE_TOKEN':UPSTREAM_TOKEN})
    spawned('mcp-server',[str(SERVER),'serve','--bind',f'127.0.0.1:{MCP}','--trusted-service','--ephemeral'],upstream)
    http=HTTP(('127.0.0.1',SSE),Handler)
    threading.Thread(target=http.serve_forever,daemon=True).start()
    wait_started(f'http://127.0.0.1:{MGMT}/api/v1/devices',GATEWAY_TOKEN)
    wait_started(f'http://127.0.0.1:{MCP}/api/v1/devices',UPSTREAM_TOKEN)
    print('PASS both actual RDC server HTTP listeners + local HTTP/SSE fixture',flush=True)
    (P/'files').mkdir()
    cli=spawned('rdc-client',[str(CLIENT),'--server',f'wss://localhost:{WSS}/device/v1/connect','--transport','wss','--device-uuid',DEV,'--ca-cert',str(P/'ca.pem'),'--client-cert',str(P/'device.pem'),'--client-key',str(P/'device.key'),'--file-root',str(P/'files'),'--enable-http-proxy'],env)
    deadline=time.monotonic()+27
    while time.monotonic()<deadline:
        _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
        try:
            v=json.loads(body)
            if any(item.get('device_uuid')==DEV and item.get('connectivity')=='online' and item.get('capabilities',{}).get('http_proxy') is True for item in v.get('items',[])):
                print('PASS actual enrolled RDC client online over mTLS control WSS',flush=True);break
        except ValueError:pass
        if cli.poll() is not None:raise RuntimeError('RDC client exited during connection')
        time.sleep(0.3)
    else:raise RuntimeError('registered RDC client never became online')
    assert 'connected http_proxy=on' in (P/'rdc-client.log').read_text(), 'client startup log incorrectly reports opt-out despite proxy opt-in'
    base=f'http://127.0.0.1:{MGMT}/devices/{DEV}'
    result,body,_=fetch(f'{base}/{SSE}/http/health',GATEWAY_TOKEN,timeout=13)
    assert result==200 and body==b'rdc-e2e-http-ok',(result,body[:1500])
    print('PASS HTTP Gateway → control WSS → auxiliary WSS → real client → loopback HTTP response',flush=True)
    mcpbody=json.dumps({'jsonrpc':'2.0','id':7,'method':'tools/list','params':{}}).encode()
    murl=f'{base}/{MCP}/mcp'
    sdk_env=env.copy()
    sdk_env.update({
        'RDC_E2E_GATEWAY_URL':murl,
        'RDC_E2E_GATEWAY_TOKEN':GATEWAY_TOKEN,
        'RDC_E2E_TARGET_TOKEN':UPSTREAM_TOKEN,
    })
    sdk_bins=[q for q in (ROOT/'target/debug/deps').glob('mcp_smoke-*') if q.is_file() and os.access(q,os.X_OK)]
    assert sdk_bins, 'official rmcp SDK fixture executable not compiled'
    sdk_bin=max(sdk_bins,key=lambda q:q.stat().st_mtime)
    cmd('official rmcp 2026-07-28 SDK initializes and tools/list and denied tools/call across BOTH real mTLS WSS links',
        [str(sdk_bin),'--ignored','--exact','sdk_gateway::official_sdk_reaches_real_client_through_both_wss_channels','--nocapture'],sdk_env)
    unauthorized,_,_=fetch(murl,GATEWAY_TOKEN,'POST',mcpbody,timeout=15)
    assert unauthorized==401,unauthorized
    print('PASS local MCP authorization remains separate (missing upstream token yields 401)',flush=True)
    sse_url=f'{base}/{SSE}/http/events'
    sse_req=urllib.request.Request(sse_url,headers={'Authorization':'Bearer '+GATEWAY_TOKEN,'Accept':'text/event-stream'})
    with urllib.request.urlopen(sse_req,timeout=9) as stream:
        assert stream.status==200 and stream.headers.get('Content-Type')=='text/event-stream'
        start=time.monotonic()
        first=stream.read(len(b'data: first\n\n'))
        assert first==b'data: first\n\n',first
        lag=time.monotonic()-start
        print(f'INFO first SSE event arrived while upstream response still blocked, lag={lag:.3f}s',flush=True)
        # An unrelated HTTP request must finish while SSE is still open on
        # the same lazy data socket (not after it completes).
        t0=time.monotonic()
        code,health,_=fetch(f'{base}/{SSE}/http/health',GATEWAY_TOKEN,timeout=5)
        assert code==200 and health==b'rdc-e2e-http-ok',(code,health[:60])
        assert time.monotonic()-t0<5,'unrelated HTTP request blocked behind SSE'
        print('PASS concurrent HTTP completes while SSE remains open over same Data WSS',flush=True)
        SSE_RELEASE.set()
        second=stream.read(len(b'data: second\n\n'))
        assert second==b'data: second\n\n',second
        print('PASS real SSE streaming first and second events through Data WSS without full-response buffering',flush=True)
    result,body,_=fetch(f'{base}/{SSE}/http/health',GATEWAY_TOKEN,timeout=9)
    assert result==200 and body==b'rdc-e2e-http-ok',(result,body[:50])
    print('PASS next HTTP request after SSE stream completes reuses live RDC control/data connection',flush=True)
    # The client startup flag is the sole opt-in. A fresh authenticated
    # control connection without it must disable every proxy route.
    os.killpg(cli.pid,signal.SIGTERM)
    cli.wait(timeout=6)
    off=spawned('rdc-client-proxy-disabled',[
        str(CLIENT),'--server',f'wss://localhost:{WSS}/device/v1/connect',
        '--transport','wss','--device-uuid',DEV,
        '--ca-cert',str(P/'ca.pem'),'--client-cert',str(P/'device.pem'),
        '--client-key',str(P/'device.key'),'--file-root',str(P/'files'),
    ],env)
    deadline=time.monotonic()+22
    while time.monotonic()<deadline:
        _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
        v=json.loads(body)
        if any(i.get('device_uuid')==DEV and i.get('connectivity')=='online'
               and i.get('capabilities',{}).get('http_proxy') is False for i in v.get('items',[])):
            break
        if off.poll() is not None:raise RuntimeError('no-proxy client exited unexpectedly')
        time.sleep(0.3)
    else:raise RuntimeError('proxy-disabled client never became current')
    assert 'connected http_proxy=off' in (P/'rdc-client-proxy-disabled.log').read_text(), 'client opt-out startup log is incorrect'
    code,body,_=fetch(f'{base}/{SSE}/http/health',GATEWAY_TOKEN,timeout=8)
    assert code==409,(code,body[:100])
    print('PASS proxy disabled after client restart without opt-in; server rejects HTTP Gateway with 409',flush=True)
    print('ALL LIVE E2E CHECKS PASSED',flush=True)
except BaseException as error:
    print('LIVE E2E FAILURE:',repr(error),flush=True)
    for name,proc,log in procs:
        print('LOG '+name+':\n'+(P/(name+'.log')).read_text(errors='replace')[-2800:],flush=True)
    sys.exit(1)
finally:
    if 'http' in locals():http.shutdown();http.server_close()
    for name,proc,log in reversed(procs):
        if proc.poll() is None:
            os.killpg(proc.pid,signal.SIGTERM)
            try:proc.wait(timeout=5)
            except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait(timeout=3)
        log.close()
    TEMPDIR.cleanup()
    print('CLEANUP: both RDC servers, RDC client, local listener, generated secrets and SQLite fixture removed',flush=True)
