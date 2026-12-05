#!/usr/bin/env python3
"""Local Coolify-TLS relay + signed device WSS proof, SQLite, HTTP/MCP/SSE."""
import base64, json, os, shlex, secrets, shutil, signal, socket, socketserver, ssl, select, subprocess, sys, tempfile, threading, time, urllib.request, urllib.error, uuid
from http.client import IncompleteRead
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT=Path(__file__).resolve().parent.parent
TARGET=os.environ.get('CARGO_TARGET_DIR')
SERVER=(Path(TARGET) if TARGET else ROOT/'services/server/target')/'debug/rdc-server'
CLIENT=Path(os.environ['RDC_E2E_CLIENT_BINARY']).resolve() if os.environ.get('RDC_E2E_CLIENT_BINARY') else (Path(TARGET) if TARGET else ROOT/'services/client/target')/'debug/rdc-client'
LEGACY_CLIENT=Path(os.environ['RDC_E2E_LEGACY_CLIENT_BINARY']).resolve(strict=True) if os.environ.get('RDC_E2E_LEGACY_CLIENT_BINARY') else None
SERVICE=Path(os.environ['RDC_E2E_SERVICE_FILE']).resolve() if os.environ.get('RDC_E2E_SERVICE_FILE') else ROOT/'services/client/packaging/linux/rdc-client.service'
TEMPDIR=tempfile.TemporaryDirectory(prefix='rdc-real-wss-e2e-')
P=Path(TEMPDIR.name)
procs=[]
DEV=None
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

def spawned(label,args,env,cwd=ROOT):
    log=open(P/(label+'.log'),'w')
    proc=subprocess.Popen(args,env=env,cwd=cwd,stdout=log,stderr=subprocess.STDOUT,start_new_session=True)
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

def service_launch(state, config):
    unit = dict(line.split('=', 1) for line in SERVICE.read_text().splitlines()
                if '=' in line and not line.startswith('#'))
    substitutions = {
        '/usr/bin/rdc-client': str(CLIENT),
        '/var/lib/rdc-client': str(state),
        '/var/lib/rdc-client/device.json': str(state/'device.json'),
        '/etc/rdc-client/device.env': str(config),
        '/var/lib/rdc-client/files': str(state/'files'),
    }
    arguments = [substitutions.get(value, value) for value in shlex.split(unit['ExecStart'])]
    assert arguments[0] == str(CLIENT)
    assert unit['User'] == unit['Group'] == 'root'
    assert unit.get('NoNewPrivileges', 'false') == 'false'
    assert arguments[arguments.index('--file-root') + 1] == '/'
    assert unit['WorkingDirectory'] == '/var/lib/rdc-client/files'
    return arguments + ['--ca-cert', str(P/'ca.pem')], Path(substitutions[unit['WorkingDirectory']])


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
    for basename in ['ca','server']:
        cmd(basename+'-p256',['openssl','genpkey','-algorithm','EC','-pkeyopt','ec_paramgen_curve:P-256','-out',str(P/(basename+'.key'))])
    cmd('root CA',['openssl','req','-x509','-new','-sha256','-days','15','-key',str(P/'ca.key'),'-out',str(P/'ca.pem'),'-subj','/CN=RDC E2E Test CA','-addext','basicConstraints=critical,CA:TRUE','-addext','keyUsage=critical,keyCertSign,cRLSign,digitalSignature'])
    cmd('server CSR',['openssl','req','-new','-sha256','-key',str(P/'server.key'),'-out',str(P/'server.csr'),'-subj','/CN=localhost'])
    (P/'server.ext').write_text('basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\n')
    cmd('server TLS certificate',['openssl','x509','-req','-in',str(P/'server.csr'),'-CA',str(P/'ca.pem'),'-CAkey',str(P/'ca.key'),'-CAcreateserial','-out',str(P/'server.pem'),'-days','15','-sha256','-extfile',str(P/'server.ext')])
    work=P/'client-work'
    work.mkdir(mode=0o700)
    profile_home=P/'user-state'
    profile=profile_home/'rdc-client'
    # Release artifacts may have a target suffix instead of the installed
    # basename. Stage exactly the selected bytes before testing PATH mode;
    # never fall through to an unrelated installed client.
    path_bin=P/'path-bin'
    path_bin.mkdir(mode=0o700)
    path_client=path_bin/'rdc-client'
    shutil.copy2(CLIENT,path_client)
    client_env=os.environ.copy()
    client_env.update({'XDG_DATA_HOME':str(profile_home),'PATH':str(path_bin)+os.pathsep+client_env.get('PATH','')})
    assert shutil.which('rdc-client',path=client_env['PATH'])==str(path_client)
    first=subprocess.run([str(CLIENT),'--init','--server',f'https://localhost:{TLS_PROXY}'],env=client_env,cwd=work,
                         stdin=subprocess.DEVNULL,capture_output=True,text=True,timeout=10)
    assert first.returncode==0 and 'generated P-256' in first.stderr and 'No server connection was requested' in first.stderr, 'offline init must create and validate the native identity'
    assert profile.is_dir() and (profile/'device.json').is_file()
    config=json.loads((profile/'device.json').read_text())
    DEV=str(uuid.UUID(config['device_uuid']))
    assert config['server']==f'wss://localhost:{TLS_PROXY}/device/v1/connect'
    assert config['version']==1 and config['file_root'] is None
    assert (profile.stat().st_mode & 0o777)==0o700 and ((profile/'device.json').stat().st_mode & 0o777)==0o600
    assert not any((profile/name).exists() for name in ['device.env','device.key','device.csr','files'])
    assert base64.b64decode(config['private_key_base64']).startswith(b'-----BEGIN PRIVATE KEY-----')
    # The legacy administrative CLI fixture consumes a public CSR file; the
    # actual client retains only its JSON and does not create this test file.
    public_request=P/'public-request.csr'
    public_request.write_bytes(base64.b64decode(config['csr_base64']))
    del config
    info=json.loads(cmd('native client system information',[str(CLIENT),'--info'],client_env))
    assert info['os']=='linux' and info['binary_architecture'] and info['logical_cpus'] and info['memory_bytes']
    print('PASS native first-run UUID, P-256 key, signed enrollment request and protected profile; no external device-key generation',flush=True)
    env=os.environ.copy()
    # Never inherit the removed issuer/subject settings from the operator shell.
    env.pop('RDC_SERVICE_ISSUER', None)
    env.pop('RDC_SERVICE_SUBJECT', None)
    env['RDC_ENCRYPTION_KEY']=secrets.token_hex(32)
    GATEWAY_TOKEN=cmd('derive isolated local API subkey',[str(SERVER),'local-api-token'],env).strip()
    assert len(GATEWAY_TOKEN)==43
    env['RDC_DATABASE_URL']=f'sqlite://{P}/registry.db?mode=rwc'
    env['RDC_OPERATOR_SUBJECT']='e2e-operator'
    cmd('SQLite signed CSR enrollment',[str(SERVER),'enroll','--device-uuid',DEV,'--csr',str(public_request),'--label','e2e-loopback-device','--os','linux','--architecture','x86_64'],env)
    cmd('approve device public key without client certificate',[str(SERVER),'approve','--device-uuid',DEV,'--csr',str(public_request)],env)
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
    cli=spawned('rdc-client',['rdc-client','--ca-cert',str(P/'ca.pem'),'--enable-http-proxy'],client_env,cwd=work)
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
    page,output=finish_terminal(terminal_call('start_process',command='pwd',timeout_ms=500))
    assert page['exit_code']==0 and output.strip()==str(work), 'terminal default must be launch cwd'
    payload=b'rdc-cwd-file-fixture\x00\xff'
    terminal_call('upload_file',path='cwd-fixture.bin',data_base64=base64.b64encode(payload).decode(),overwrite=False)
    assert (work/'cwd-fixture.bin').read_bytes()==payload
    downloaded=terminal_call('download_file',path='cwd-fixture.bin',max_bytes=len(payload))
    assert base64.b64decode(downloaded['data_base64'])==payload
    print('PASS default terminal cwd and binary file transfers use the isolated launch directory',flush=True)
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
    # A new grant must not resurrect the already admitted SSE operation.
    # These are isolated fixture CLI calls against the same SQLite registry.
    SSE_RELEASE.clear()
    with urllib.request.urlopen(sse_req,timeout=12) as stream:
        assert stream.read(len(b'data: first\n\n'))==b'data: first\n\n'
        grant=[str(SERVER),'grant-access','--device-uuid',DEV,'--issuer','rdc-local','--subject','api']
        cmd('withdraw fixture caller grant',grant+['--revoke'],env)
        cmd('reissue fixture caller grant',grant,env)
        SSE_RELEASE.set()
        try:
            remaining=stream.read(len(b'data: second\n\n'))
        except IncompleteRead as error:
            remaining=error.partial
        except ConnectionResetError:
            remaining=b''
        assert not remaining, 'old stream delivered bytes under a replacement grant'
    result,body,_=fetch(f'{base}/{SSE}/http/health',GATEWAY_TOKEN,timeout=9)
    assert result==200 and body==b'rdc-e2e-http-ok',(result,body[:50])
    print('PASS replaced grant cancels old SSE stream and permits fresh authorized request',flush=True)
    # The client startup flag is the sole opt-in. A fresh authenticated
    # control connection without it must disable every proxy route.
    before_pause=(profile/'device.json').read_bytes()
    assert 'runtime_lock=held' in cmd('inspect running client profile',[str(CLIENT),'--status'],client_env)
    denied=subprocess.run([str(CLIENT),'--logout'],env=client_env,cwd=work,capture_output=True,text=True,timeout=5)
    assert denied.returncode!=0 and 'ResourceExhausted' in denied.stderr
    assert (profile/'device.json').read_bytes()==before_pause
    os.killpg(cli.pid,signal.SIGTERM)
    cli.wait(timeout=6)
    deadline=time.monotonic()+12
    while time.monotonic()<deadline:
        _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
        if any(i.get('device_uuid')==DEV and i.get('connectivity')=='offline' for i in json.loads(body).get('items',[])):
            break
        time.sleep(0.25)
    else:raise AssertionError('stopped fixture client did not become offline')
    assert 'connection_intent=paused' in cmd('pause stopped user-profile client',[str(CLIENT),'--logout'],client_env)
    paused=(profile/'device.json').read_bytes()
    expected=json.loads(before_pause)|{'connection_paused':True}
    assert json.loads(paused)==expected
    cmd('paused foreground launch exits without connection',[str(CLIENT)],client_env)
    _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
    assert any(i.get('device_uuid')==DEV and i.get('connectivity')=='offline' for i in json.loads(body).get('items',[]))
    assert (profile/'device.json').read_bytes()==paused
    portable=P/'portable'
    portable.mkdir(mode=0o700)
    shutil.copy2(CLIENT,portable/'rdc-client')
    # Explicit migration of an isolated fixture, not duplication of a live identity.
    profile.rename(portable/'rdc-data')
    portable_binary=str(portable/'rdc-client')
    assert 'connection_intent=paused' in cmd('inspect moved portable profile',[portable_binary,'--portable','--status'],client_env)
    cmd('paused portable launch exits without connection',[portable_binary,'--portable'],client_env)
    assert 'connection_intent=enabled' in cmd('resume same portable identity',[portable_binary,'--portable','--resume'],client_env)
    assert (portable/'rdc-data'/'device.json').read_bytes()==before_pause
    off=spawned('rdc-client-proxy-disabled',[
        str(portable/'rdc-client'),'--portable','--ca-cert',str(P/'ca.pem'),
    ],client_env,cwd=portable)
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
    # Recreate the historical split Linux service layout from the same
    # already approved fixture after stopping its portable incarnation.
    os.killpg(off.pid,signal.SIGTERM)
    off.wait(timeout=6)
    service_state=P/'service-state'
    (portable/'rdc-data').rename(service_state)
    identity=json.loads((service_state/'device.json').read_bytes())
    private=base64.b64decode(identity['private_key_base64'])
    external=P/'etc-service'
    external.mkdir(mode=0o700)
    legacy=external/'device.env'
    legacy.write_text(f"RDC_SERVER={identity['server']}\nRDC_DEVICE_UUID={identity['device_uuid']}\n")
    legacy.chmod(0o640)
    (service_state/'device.key').write_bytes(private)
    (service_state/'device.key').chmod(0o600)
    (service_state/'device.json').unlink()
    service_files=service_state/'files'
    service_files.mkdir(mode=0o700)
    (service_files/'keep.txt').write_text('legacy-user-content')
    legacy_contents=legacy.read_bytes()
    if LEGACY_CLIENT is not None:
        # Use the actual historical executable and its original service
        # invocation, not a synthetic lower package version of new code.
        assert LEGACY_CLIENT.read_bytes()!=CLIENT.read_bytes(), 'legacy executable must differ from candidate'
        old=spawned('rdc-client-legacy',[
            str(LEGACY_CLIENT),'--data-dir',str(service_state),'--config',str(legacy),
            '--ca-cert',str(P/'ca.pem'),
        ],client_env,cwd=service_state)
        deadline=time.monotonic()+25
        while time.monotonic()<deadline:
            if old.poll() is not None:raise RuntimeError('historical service client exited unexpectedly')
            _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
            if 'connected http_proxy=off' in (P/'rdc-client-legacy.log').read_text() and any(
                    i.get('device_uuid')==DEV and i.get('connectivity')=='online'
                    for i in json.loads(body).get('items',[])):
                break
            time.sleep(0.25)
        else:raise RuntimeError('historical service client did not connect')
        page,output=finish_terminal(terminal_call('start_process',command='printf old-runtime-ok',timeout_ms=500))
        assert page['exit_code']==0 and output.strip()=='old-runtime-ok'
        assert base64.b64decode(terminal_call('download_file',path='keep.txt',max_bytes=100)['data_base64'])==b'legacy-user-content'
        old_payload=b'written-by-old-runtime\x00\xff'
        terminal_call('upload_file',path='old-runtime.bin',data_base64=base64.b64encode(old_payload).decode(),overwrite=False)
        assert (service_files/'old-runtime.bin').read_bytes()==old_payload
        os.killpg(old.pid,signal.SIGTERM)
        old.wait(timeout=6)
        assert not (service_state/'device.json').exists()
        assert (service_state/'device.key').read_bytes()==private and legacy.read_bytes()==legacy_contents
        print('PASS actual historical runtime attaches and executes MCP before upgrade; old profile and files preserved',flush=True)
    args,cwd=service_launch(service_state,legacy)
    daemon=spawned('rdc-client-service',args,client_env,cwd=cwd)
    deadline=time.monotonic()+25
    while time.monotonic()<deadline:
        if daemon.poll() is not None:raise RuntimeError('service-mode client exited unexpectedly')
        _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
        if 'connected http_proxy=off' in (P/'rdc-client-service.log').read_text() and any(
                i.get('device_uuid')==DEV and i.get('connectivity')=='online'
                for i in json.loads(body).get('items',[])):
            break
        time.sleep(0.25)
    else:raise RuntimeError('migrated service client did not connect')
    migrated=json.loads((service_state/'device.json').read_bytes())
    assert migrated['device_uuid']==DEV and base64.b64decode(migrated['private_key_base64'])==private
    assert not (service_state/'device.key').exists() and legacy.is_file()
    assert migrated['legacy_provisioned'] is True
    assert (service_files/'keep.txt').read_text()=='legacy-user-content'
    page,output=finish_terminal(terminal_call('start_process',command='pwd',timeout_ms=500))
    assert page['exit_code']==0 and output.strip()==str(service_files)
    assert base64.b64decode(terminal_call('download_file',path=str((service_files/'keep.txt').relative_to('/')),max_bytes=100)['data_base64'])==b'legacy-user-content'
    assert 'Verification code:' not in (P/'rdc-client-service.log').read_text()
    assert legacy.read_bytes()==legacy_contents
    if LEGACY_CLIENT is not None:
        assert base64.b64decode(terminal_call('download_file',path=str((service_files/'old-runtime.bin').relative_to('/')),max_bytes=len(old_payload))['data_base64'])==old_payload
        print('PASS migrated runtime reads bytes written by historical runtime with the same registered identity',flush=True)
    del private,identity,migrated
    print('PASS actual packaged service command migrates split profile, reuses approved UUID/key, connects without pairing, and preserves file root',flush=True)
    service_document=service_state/'device.json'
    before_service_pause=service_document.read_bytes()
    os.killpg(daemon.pid,signal.SIGTERM)
    daemon.wait(timeout=6)
    selector=['--data-dir',str(service_state),'--config',str(service_document)]
    cmd('pause stopped installed-service profile',[str(CLIENT),'--logout',*selector],client_env)
    cmd('paused packaged service invocation exits without connecting',args,client_env)
    assert json.loads(service_document.read_bytes())==json.loads(before_service_pause)|{'connection_paused':True}
    cmd('resume installed-service profile',[str(CLIENT),'--resume',*selector],client_env)
    assert service_document.read_bytes()==before_service_pause
    assert (service_files/'keep.txt').read_text()=='legacy-user-content'
    daemon=spawned('rdc-client-service-resumed',args,client_env,cwd=cwd)
    deadline=time.monotonic()+25
    while time.monotonic()<deadline:
        if daemon.poll() is not None:raise AssertionError('resumed service exited')
        _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
        if 'connected http_proxy=off' in (P/'rdc-client-service-resumed.log').read_text() and any(
                i.get('device_uuid')==DEV and i.get('connectivity')=='online' for i in json.loads(body).get('items',[])):
            break
        time.sleep(0.25)
    else:raise AssertionError('resumed service did not connect')
    print('PASS local pause/resume preserves service identity and files; same grant reconnects',flush=True)
    # Administrative suspension is durable across CLI/server processes and
    # does not change the local profile or caller grants.
    _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
    old_generation=next(i['connection_generation'] for i in json.loads(body)['items'] if i['device_uuid']==DEV)
    cmd('suspend live device administratively',[str(SERVER),'suspend-device','--device-uuid',DEV],env)
    _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
    suspended=next(i for i in json.loads(body)['items'] if i['device_uuid']==DEV)
    assert suspended['enrollment_status']=='suspended' and suspended['connectivity']=='offline',suspended
    assert not any(suspended['capabilities'].values()) and suspended['connection_generation'] is None
    blocked={'jsonrpc':'2.0','id':43,'method':'tools/call',
             'params':{'name':'start_process','arguments':{'device_id':DEV,'command':'printf forbidden > suspended-command.txt'},
                       '_meta':{'io.modelcontextprotocol/protocolVersion':'2026-07-28',
                                'io.modelcontextprotocol/clientCapabilities':{}}}}
    code,body,_=fetch(f'http://127.0.0.1:{MGMT}/mcp',GATEWAY_TOKEN,'POST',json.dumps(blocked).encode(),
                        extra={'Mcp-Method':'tools/call','Mcp-Name':'start_process'},timeout=12)
    assert code==200 and json.loads(body)['result']['isError']
    assert not (service_files/'suspended-command.txt').exists()
    if daemon.poll() is None:
        os.killpg(daemon.pid,signal.SIGTERM)
        daemon.wait(timeout=6)
    denied=subprocess.run(args+['--once'],env=client_env,cwd=cwd,stdin=subprocess.DEVNULL,capture_output=True,text=True,timeout=15)
    assert denied.returncode!=0 and 'heartbeat=ok' not in denied.stdout
    cmd('resume administratively suspended device',[str(SERVER),'resume-device','--device-uuid',DEV],env)
    daemon=spawned('rdc-client-admin-resumed',args,client_env,cwd=cwd)
    deadline=time.monotonic()+25
    while time.monotonic()<deadline:
        if daemon.poll() is not None:raise AssertionError('admin resumed client exited')
        _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
        current=next(i for i in json.loads(body)['items'] if i['device_uuid']==DEV)
        if current['connectivity']=='online' and current['enrollment_status']=='approved':
            assert int(current['connection_generation'])>int(old_generation)
            break
        time.sleep(0.25)
    else:raise AssertionError('admin resumed device did not connect')
    assert service_document.read_bytes()==before_service_pause
    page,output=finish_terminal(terminal_call('start_process',command='printf admin-resume-ok',timeout_ms=500))
    assert page['exit_code']==0 and output.strip()=='admin-resume-ok'
    print('PASS admin suspension masks capabilities, denies dispatch and reconnect, and resume requires a new route',flush=True)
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
    # Prove a new connection attempt, rather than depending on retry timing.
    # Stop only the owned fixture process so its profile lock is released.
    if daemon.poll() is None:
        os.killpg(daemon.pid,signal.SIGTERM)
        daemon.wait(timeout=6)
    denied=subprocess.run(args+['--once'],env=client_env,cwd=cwd,
                          stdin=subprocess.DEVNULL,capture_output=True,text=True,timeout=15)
    assert denied.returncode!=0 and 'heartbeat=ok' not in denied.stdout, 'revoked client attached'
    _,body,_=fetch(f'http://127.0.0.1:{MGMT}/api/v1/devices',token=GATEWAY_TOKEN)
    view=json.loads(body)
    matching=[item for item in view.get('items',[]) if item.get('device_uuid')==DEV]
    assert matching and matching[0].get('connectivity')=='offline',matching
    refused=subprocess.run([str(SERVER),'resume-device','--device-uuid',DEV],env=env,cwd=ROOT,
                           capture_output=True,text=True,timeout=10)
    assert refused.returncode!=0, 'permanent revocation was incorrectly reversible'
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
