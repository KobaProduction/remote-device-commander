#!/usr/bin/env python3
"""Local Coolify-TLS relay + signed device WSS proof, SQLite, HTTP/MCP/SSE."""
import json, os, secrets, shutil, signal, socket, socketserver, ssl, select, subprocess, sys, tempfile, threading, time, urllib.request, urllib.error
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
GATEWAY_TOKEN=None
UPSTREAM_TOKEN=None
HTTP=ThreadingHTTPServer
SSE_RELEASE=threading.Event()
PORTS=[]
def port():
    s=socket.socket();s.bind(('127.0.0.1',0));p=s.getsockname()[1];s.close();PORTS.append(p);return p
MGMT,WSS,TLS_PROXY,MCP,SSE=[port() for _ in range(5)]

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

class TlsEdge(socketserver.ThreadingMixIn, socketserver.TCPServer):
    allow_reuse_address=True
    daemon_threads=True

class Relay(socketserver.BaseRequestHandler):
    """No authentication at the TLS edge: RDC itself must prove device keys."""
    def handle(self):
        try:
            with self.server.tls_context.wrap_socket(self.request,server_side=True) as incoming:
                with socket.create_connection(('127.0.0.1',WSS),timeout=5) as backend:
                    while True:
                        # SSL has its own decrypted buffer; drain it before select.
                        ready=([incoming] if incoming.pending() else
                               select.select([incoming,backend],[],[],45)[0])
                        if not ready:return
                        for source in ready:
                            payload=source.recv(65536)
                            if not payload:return
                            (backend if source is incoming else incoming).sendall(payload)
        except (OSError,ssl.SSLError):
            pass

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
        headers.setdefault('Mcp-Method','tools/list')
    req=urllib.request.Request(url,headers=headers,data=data,method=method)
    try:
        with urllib.request.urlopen(req,timeout=timeout) as resp:
            return resp.status,resp.read(1_200_000),dict(resp.headers)
    except urllib.error.HTTPError as e:
        return e.code,e.read(100_000),dict(e.headers)

def terminal_call(name, **args):
    message={'jsonrpc':'2.0','id':42,'method':'tools/call',
             'params':{'name':name,'arguments':{'device_id':DEV,**args},
                       '_meta':{'io.modelcontextprotocol/protocolVersion':'2026-07-28',
                                'io.modelcontextprotocol/clientCapabilities':{}}}}
    status,body,_=fetch(f'http://127.0.0.1:{MGMT}/mcp',GATEWAY_TOKEN,
                        'POST',json.dumps(message).encode(),
                        extra={'Mcp-Method':'tools/call','Mcp-Name':name},timeout=12)
    assert status==200,(name,status,body[:300])
    response=json.loads(body)
    result=response['result']
    assert not result.get('isError'),(name,result)
    return json.loads(result['content'][0]['text'])

def finish_terminal(page):
    output=page.get('text','')
    limit=time.monotonic()+8
    while time.monotonic()<limit:
        if page.get('output_complete') is True and not page.get('more_output'):
            return page,output
        page=terminal_call('read_process_output',sid=page['sid'],
                           cursor=page['next_cursor'],timeout_ms=500)
        output+=page.get('text','')
    raise AssertionError('terminal did not finish and drain output')

def terminal_checks():
    # Bound the waiting command even if the fixture fails before sending input.
    page=terminal_call('start_process',command="timeout --foreground 8 /bin/sh -c 'printf READY; read line; printf \"RESULT:%s\\n\" \"$line\"; exit 7'",
                       timeout_ms=1000)
    sid=page['sid']
    assert page['device_id']==DEV and page['state']=='running',page
    page=terminal_call('interact_with_process',sid=sid,input='fixture-message\n',
                       cursor=page['next_cursor'],timeout_ms=1000)
    assert page['input_accepted'] is True,page
    page,output=finish_terminal(page)
    assert page['exit_code']==7 and 'RESULT:fixture-message' in output,(page,output)
    assert not Path('/proc',page['os_pid']).exists(),'interactive child was not reaped'
    print('PASS native MCP interactive input, output continuation and exit code over signed WSS',flush=True)

    for number in range(140):
        page,output=finish_terminal(terminal_call('start_process',command=f'printf RDC_SLOT_{number}',timeout_ms=500))
        assert page['exit_code']==0 and output==f'RDC_SLOT_{number}',(page,output)
        assert not Path('/proc',page['os_pid']).exists(),'completed child was not reaped'
    print('PASS 140 sequential commands exceed replay history capacity without exhaustion or zombie children',flush=True)

    page=terminal_call('start_process',command="printf 'Привет\\nвторая строка\\n'",timeout_ms=500)
    page,_=finish_terminal(page)
    sid=page['sid']
    args={'sid':sid,'cursor':'0','max_bytes':5}
    first=terminal_call('read_process_output',**args)
    assert first==terminal_call('read_process_output',**args),'reader consumed shared cursor'
    text=first['text']
    page=first
    while page['more_output']:
        previous=page['next_cursor']
        page=terminal_call('read_process_output',sid=sid,cursor=previous,max_bytes=5)
        assert page['next_cursor']!=previous,page
        text+=page['text']
    assert text.replace('\r','')=='Привет\nвторая строка\n',text
    tail=terminal_call('read_process_output',sid=sid,tail_lines=1)
    assert tail['text'].replace('\r','')=='вторая строка\n',tail
    print('PASS independent readers, UTF-8 continuation and bounded tail output',flush=True)

    first=terminal_call('start_process',command='exec sleep 8',timeout_ms=0)
    second=terminal_call('start_process',command='exec sleep 8',timeout_ms=0)
    assert first['sid']!=second['sid']
    terminal_call('force_terminate',sid=first['sid'])
    first_done,_=finish_terminal(terminal_call('read_process_output',sid=first['sid']))
    assert first_done['state']=='terminated',first_done
    other=terminal_call('read_process_output',sid=second['sid'])
    assert other['state']=='running',other
    terminal_call('force_terminate',sid=second['sid'])
    second_done,_=finish_terminal(terminal_call('read_process_output',sid=second['sid']))
    assert second_done['state']=='terminated',second_done
    sessions=terminal_call('list_sessions')['sessions']
    assert len(sessions)<=8 and all(s['state']!='running' for s in sessions),sessions
    print('PASS isolated parallel sessions, explicit termination and bounded history',flush=True)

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
    print('START local HTTPS edge relay + signed P-256 WSS proof + SQLite; no Docker',flush=True)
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
    env['RDC_ENCRYPTION_KEY']=secrets.token_hex(32)
    GATEWAY_TOKEN=cmd('derive isolated local API subkey',[str(SERVER),'local-api-token'],env).strip()
    assert len(GATEWAY_TOKEN)==43
    env['RDC_DATABASE_URL']=f'sqlite://{P}/registry.db?mode=rwc'
    env['RDC_OPERATOR_SUBJECT']='e2e-operator'
    cmd('SQLite signed CSR enrollment',[str(SERVER),'enroll','--device-uuid',DEV,'--csr',str(P/'device.csr'),'--label','e2e-loopback-device','--os','linux','--architecture','x86_64'],env)
    cmd('approve device public key without client certificate',[str(SERVER),'approve','--device-uuid',DEV,'--csr',str(P/'device.csr')],env)
    cmd('grant principal access to device',[str(SERVER),'grant-access','--device-uuid',DEV,'--issuer','rdc-local','--subject','api'],env)
    service=env.copy(); service.update({'RDC_DEVICE_WSS_BIND':f'127.0.0.1:{WSS}'})
    spawned('rdc-server',[str(SERVER),'serve','--bind',f'127.0.0.1:{MGMT}'],service)
    upstream=env.copy();upstream['RDC_ENCRYPTION_KEY']=secrets.token_hex(32)
    UPSTREAM_TOKEN=cmd('derive independent upstream local API subkey',[str(SERVER),'local-api-token'],upstream).strip()
    spawned('mcp-server',[str(SERVER),'serve','--bind',f'127.0.0.1:{MCP}','--ephemeral'],upstream)
    http=HTTP(('127.0.0.1',SSE),Handler)
    threading.Thread(target=http.serve_forever,daemon=True).start()
    tls_context=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls_context.minimum_version=ssl.TLSVersion.TLSv1_3
    tls_context.load_cert_chain(str(P/'server.pem'),str(P/'server.key'))
    proxy=TlsEdge(('127.0.0.1',TLS_PROXY),Relay)
    proxy.tls_context=tls_context
    threading.Thread(target=proxy.serve_forever,daemon=True).start()
    print('PASS local TLS-terminating edge forwards raw WSS to RDC',flush=True)
    wait_started(f'http://127.0.0.1:{MGMT}/api/v1/devices',GATEWAY_TOKEN)
    wait_started(f'http://127.0.0.1:{MCP}/api/v1/devices',UPSTREAM_TOKEN)
    print('PASS both actual RDC server HTTP listeners + local HTTP/SSE fixture',flush=True)
    profile_home=P/'user-state'
    profile=profile_home/'rdc-client'
    profile.mkdir(mode=0o700,parents=True)
    (P/'device.key').rename(profile/'device.key')
    (profile/'device.key').chmod(0o600)
    (profile/'files').mkdir(mode=0o700)
    (profile/'device.env').write_text(f'RDC_SERVER=wss://localhost:{TLS_PROXY}/device/v1/connect\nRDC_DEVICE_UUID={DEV}\n')
    client_env=os.environ.copy()
    client_env.update({'XDG_DATA_HOME':str(profile_home),'PATH':str(CLIENT.resolve().parent)+os.pathsep+client_env.get('PATH','')})
    cli=spawned('rdc-client',['rdc-client','--ca-cert',str(P/'ca.pem'),'--enable-http-proxy'],client_env)
    deadline=time.monotonic()+27
    while time.monotonic()<deadline:
        _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
        try:
            v=json.loads(body)
            if any(item.get('device_uuid')==DEV and item.get('connectivity')=='online' and item.get('capabilities',{}).get('http_proxy') is True for item in v.get('items',[])):
                print('PASS actual enrolled RDC client online via signed-key control WSS',flush=True);break
        except ValueError:pass
        if cli.poll() is not None:raise RuntimeError('RDC client exited during connection')
        time.sleep(0.3)
    else:raise RuntimeError('registered RDC client never became online')
    assert 'connected http_proxy=on' in (P/'rdc-client.log').read_text(), 'client startup log incorrectly reports opt-out despite proxy opt-in'
    duplicate=subprocess.run([str(CLIENT),'--data-dir',str(profile),'--ca-cert',str(P/'ca.pem'),'--once'],env=client_env,cwd=ROOT,capture_output=True,text=True,timeout=5)
    assert duplicate.returncode!=0 and 'ResourceExhausted' in duplicate.stderr, 'concurrent profile was not rejected'
    print('PASS default user profile starts via PATH and concurrent profile is rejected',flush=True)
    terminal_checks()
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
    cmd('official rmcp 2026-07-28 SDK tools/list and denied tools/call over signed-key control/data WSS through a TLS edge',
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
    portable=P/'portable'
    portable.mkdir(mode=0o700)
    shutil.copy2(CLIENT,portable/'rdc-client')
    # Explicit migration of an isolated fixture, not duplication of a live identity.
    profile.rename(portable/'rdc-data')
    off=spawned('rdc-client-proxy-disabled',[
        str(portable/'rdc-client'),'--portable','--ca-cert',str(P/'ca.pem'),
    ],client_env)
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
    print('PASS same client executable connects in portable mode after explicit profile move',flush=True)
    print('PASS proxy disabled after client restart without opt-in; server rejects HTTP Gateway with 409',flush=True)
    cmd('revoke registered device public key',[str(SERVER),'revoke-device','--device-uuid',DEV],env)
    deadline=time.monotonic()+15
    while time.monotonic()<deadline:
        _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
        view=json.loads(body)
        matching=[item for item in view.get('items',[]) if item.get('device_uuid')==DEV]
        if matching and matching[0].get('connectivity')=='offline':
            break
        time.sleep(0.35)
    else:
        raise RuntimeError('revoked device retained its live route')
    # The client keeps reconnecting with a real P-256 signature, but a
    # previously approved now-revoked key must not restore connectivity.
    time.sleep(1.5)
    _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
    view=json.loads(body)
    matching=[item for item in view.get('items',[]) if item.get('device_uuid')==DEV]
    assert matching and matching[0].get('connectivity')=='offline',matching
    print('PASS device revocation closes live WSS route and rejects signed reconnect',flush=True)
    print('ALL LIVE E2E CHECKS PASSED',flush=True)
except BaseException as error:
    print('LIVE E2E FAILURE:',repr(error),flush=True)
    for name,proc,log in procs:
        print('LOG '+name+':\n'+(P/(name+'.log')).read_text(errors='replace')[-2800:],flush=True)
    sys.exit(1)
finally:
    if 'proxy' in locals():proxy.shutdown();proxy.server_close()
    if 'http' in locals():http.shutdown();http.server_close()
    for name,proc,log in reversed(procs):
        if proc.poll() is None:
            os.killpg(proc.pid,signal.SIGTERM)
            try:proc.wait(timeout=5)
            except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait(timeout=3)
        log.close()
    TEMPDIR.cleanup()
    print('CLEANUP: RDC servers, client, TLS edge relay, temporary secrets and SQLite fixture removed',flush=True)
