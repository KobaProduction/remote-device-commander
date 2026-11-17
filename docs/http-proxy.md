# Device HTTP reverse proxy — opt-in MVP

**Status:** the opt-in launch switch and bounded device-loopback HTTP adapter are implemented and exercised in isolated WSS fixtures. A **bounded HTTP Gateway is implemented for the autonomous locally derived API Bearer identity**, with current per-device access checks; Live HTTP/SSE response streaming now uses data-WSS byte credit and scoped cancellation in isolated fixtures; OAuth/OIDC, complete MCP host interoperability and real-device release acceptance remain unimplemented or unverified. [Entity model](system-model.md) defines identity; [device protocol](protocol.md) owns Protobuf and route fencing; [on-demand auxiliary channel](data-channel.md) owns two-WSS wake/sleep, timeout and sharing lifecycle. This page owns proxy opt-in, HTTP behavior and loopback safety requirements.

## Activation is controlled by the device client

The operator decides whether to expose local HTTP services **when starting the RDC client on the device**. Supported launch switch for WSS clients built with HTTP proxy support:

```text
rdc-client --enable-http-proxy
```

The switch is parsed by the current Rust device client and requires WSS transport plus the compiled `http-proxy` feature. If absent, HTTP proxy is **OFF**. A server-side setting, MCP method, remote agent or persisted endpoint cannot enable it. There is no runtime remote toggle. This local startup capability does not itself expose an externally usable HTTP gateway.

1. On connection/reconnection, the client advertises `http_proxy: true` **only** if it was launched with the switch and the binary supports the feature. Otherwise it advertises false or omits it.
2. The server stores the **current connection capability**, not a permanent proxy permission on `Device`. When false/offline, it rejects `proxy_open`, `proxy_request` and HTTP gateway routes with `CAPABILITY_DISABLED` or `DEVICE_UNAVAILABLE`.
3. The client checks its own local flag again before each HTTP connection. It refuses proxied requests even if a misconfigured server dispatches one.
4. Restarting without the switch disables new proxy sessions; old proxy routes/streams are closed or invalidated. Reconnecting an enabled client renegotiates and allows new requests. A disconnect must not silently open an inbound listener.

**No proxy-specific access grants, endpoint approvals, roles or policy tables.** The RDC server continues to authenticate callers and verify their existing **device access**. An authenticated caller already allowed to use this device may use proxy functionality **if and only if the client enabled it**.

## Connectivity

```mermaid
flowchart LR
    M["Authorized HTTP / MCP client"] -->|"HTTPS"| S["RDC server"]
    C -->|"always outbound control WSS"| S
    C -->|"lazy outbound data WSS"| S
    C -.->|"requires startup switch"| H["Loopback HTTP / MCP service"]
    classDef outer fill:#dbeafe,stroke:#2563eb,color:#1e40af,stroke-width:2px
    classDef device fill:#fef3c7,stroke:#d97706,color:#92400e,stroke-width:2px
    classDef service fill:#dcfce7,stroke:#16a34a,color:#166534,stroke-width:2px
    class M,S outer
    class C device
    class H service
```

The server authorizes the request over the **persistent control WSS**, then the client initiates a **lazy auxiliary WSS** for the HTTP request/response stream. Headers and binary/SSE bodies travel through typed multiplexed streams on that auxiliary connection. The client makes an HTTP call to its **own loopback** service; no public inbound device port or additional reverse-proxy daemon is required. Other file and HTTP streams can share the auxiliary connection without delaying terminal commands.

Enabling this switch makes *all loopback HTTP ports on that device* potentially
reachable to callers already authorized for that device. Some local services
may be administrative or privileged. This risk is an intentional consequence
of the simple on/off design; anyone enabling the switch must trust their RDC
callers and should avoid running sensitive unauthenticated local APIs under
that account. The initial target scope is **only loopback** (`127.0.0.1`,
`::1`) and an explicitly selected port, not arbitrary LAN/Internet hosts.

## Minimal proxy interfaces

| Method (conceptual) | Input | Result |
| --- | --- | --- |
| `proxy_open` | `device_uuid`, optional `access_session_uuid`, target loopback port and base path | `proxy_session_uuid` if device currently advertises enabled proxy; otherwise `CAPABILITY_DISABLED` |
| `proxy_request` | `proxy_session_uuid`, HTTP method, relative path, headers, optional body | HTTP status, headers, bounded body or streaming response |
| `proxy_close` | `proxy_session_uuid` | close that route and its active streams |
| `proxy_list` | device/access context | current caller-visible proxy session IDs; not a network port scan |

### Why a `proxy_request` operation exists

`proxy_open` registers the device-local route and returns its `proxy_session_uuid`; `proxy_close` removes it. They are **control-plane** operations, not HTTP request forwarding. `proxy_request` currently provides a JSON/MCP convenience call for one HTTP method/path/body when the caller cannot issue ordinary authenticated HTTP requests to an RDC gateway URL.

For a real MCP Streamable HTTP proxy, the **preferred public interface** is `proxy_open` followed by normal authenticated HTTP GET/POST/SSE on an RDC gateway URL. The reverse proxy then automatically opens/reuses the auxiliary WSS and internally runs `RequestProxy`/stream data frames for each incoming HTTP request. An AI agent should not have to call `proxy_request` separately to make `tools/list` or `tools/call` work. `proxy_request` is an existing diagnostic/manual API, **not** part of the public Gateway URL contract or a compatibility alias. A bounded authenticated URL Gateway is now an HTTP presentation adapter: it opens/reuses the existing `ProxySession` for the same authenticated caller, current device route, selected port and base path, then invokes the same `ProxyControl` use case as the MCP tool. A registered port still does not initiate local HTTP I/O until a request arrives. The public URL path now relays SSE bodies without waiting for complete JSON aggregation; external OAuth login and full MCP client interoperability remain unfinished.

A `ProxySession` refers to one device + one chosen loopback target and has
its own identifier. It is **not** a terminal session, file transfer, HTTP stream, MCP protocol session or WebSocket connection. Registering a route does not require immediately opening the auxiliary socket. On the first authenticated HTTP request the server signals demand over control WSS; the client dials the data channel outbound. A dormant route may survive channel closure and automatically wake the channel for later requests.
Terminal operations require `terminal_session_uuid`; uploads/downloads
require `transfer_uuid`. Neither a remote file nor an HTTP method requires a
new global `Action` entity.

## Public MCP and HTTP gateway routes

The gateway uses **two symmetrical URL families** with the device UUID and
loopback port in the same positions:

| External route | Device-local target |
| --- | --- |
| `/devices/{device_uuid}/{port}/mcp` | `http://127.0.0.1:{port}/mcp` |
| `/devices/{device_uuid}/{port}/http` | `http://127.0.0.1:{port}/` |
| `/devices/{device_uuid}/{port}/http/{path...}` | `http://127.0.0.1:{port}/{path...}` |

The query string is preserved. The suffix `/mcp` is our conventional
public and local default, **not** a path required by the MCP specification.
A future target profile may map that public endpoint to another explicitly
configured local MCP path without exposing arbitrary network destinations.

Both families are mounted on RDC Server's existing management HTTP listener.
They reuse one authenticated, caller- and control-fence-bound volatile proxy
session for each device, port and base path. A route ID is never a grant.
Registering a route does not open the auxiliary WSS without actual work.
No independently persisted `HttpEndpoint` or `PublishedHttpRoute`
permission entity is introduced.

## Two independent authentication boundaries

1. **External caller → RDC Server**: verify RDC's autonomous local API
   Bearer credential (currently implemented) or, after the common verifier is
   delivered, an OAuth/OIDC identity from the existing provider such as
   **ZITADEL**. Check current per-device access and client HTTP opt-in on
   **every request**. Human browser BFF sessions, client OAuth and trusted
   machine-to-machine credentials must share this authorization boundary.
2. **RDC Client → device-local HTTP/MCP target**: separately selected target
   credentials. A target may require no authentication, HTTP Basic,
   a distinct static Bearer/API key, or a separately audience-bound
   OAuth access token. Never treat an RDC credential or arbitrary user
   ID token as a valid target-service credential merely because an
   identity provider issued it.

The current autonomous local API Gateway permits per-request Basic or Bearer
credentials in `X-RDC-Upstream-Authorization`; only then does it
produce the local `Authorization` header. It supports explicitly nominated
custom `X-*` target headers via
`X-RDC-Upstream-Header-X-Api-Key` → `X-Api-Key` (example).
Dangerous connection, host, forwarded-identity and proxy-authentication
headers are denied. No upstream credential is stored by this per-request
mechanism. Secrets must be supplied only through a trusted HTTPS ingress,
must not enter a URL, frontend persistence or logs, and must not be mistaken
for the RDC authorization token. Device responses use `Cache-Control: private, no-store`
regardless of downstream caching directives.

**Not yet implemented:** named upstream authentication profiles, server-side
secret references/rotation, OAuth consent and token exchange for separately
protected downstream MCP servers, public MCP OAuth protected-resource
metadata/`WWW-Authenticate` discovery, authenticated browser BFF and real-device/live-MCP-host streaming acceptance. A future persistent profile must store *references* to an
authorized secret manager rather than passwords, access tokens or refresh
tokens in route identifiers, URLs, SQLite or Git. Upstream OAuth requires
its own validated issuer, intended resource/audience and per-caller consent
or explicit service identity; token passthrough is not a safe substitute.

The **public Gateway streams** HTTP/SSE response bytes as they arrive, using
per-stream credit limited to one 64 KiB outstanding body window and bounded
queues on the shared auxiliary WSS. The device cannot emit a response body
before credit is granted after the head; consuming a chunk replenishes its
credit. Dropped or stalled external readers cancel only that stream. The
separate MCP JSON `proxy_request` convenience tool still aggregates a final
response capped at **1 MiB**. Request bodies remain capped at 64 KiB in
both modes. Isolated tests exercise delayed SSE completion, local loopback
HTTP, payloads larger than 1 MiB and independent stream cancellation;
physical remote-device and production MCP-host acceptance is still open.
The management server currently binds HTTP to loopback; external HTTPS
ingress and the common OAuth/OIDC verifier remain required for public use.

Additional network-level interoperability tests run the official pinned Rust
`rmcp` SDK with MCP 2026-07-28 **without a legacy fallback**, through the
public `/devices/{device_uuid}/{port}/mcp` Gateway URL to a separate real
`rmcp` server bound to device-local loopback. Both `tools/list` and a denied
`tools/call` complete over actual HTTP sockets, with distinct RDC and target
Bearer tokens. Another network fixture checks independent Basic and API-key
authorization for an ordinary HTTP target. These fixtures use a test-only
fixed-loopback adapter in place of the mTLS Data WSS segment; that segment
has separate binary multiplexing and streaming-credit acceptance tests.
A separate opt-in [live Linux acceptance test](../scripts/test-live-wss-e2e.py) now exercises the official SDK through the **real RDC Client and both signed-key control/data WSS sockets behind a test HTTPS edge** to a local MCP server. It also tests concurrent SSE and HTTP on one Data WSS, reuses that connection, and verifies HTTP is denied after restarting the client without opt-in. This is an actual executable single-host test with generated encrypted SQLite state, device keys and test-edge TLS; remote hardware, public HTTPS/OAuth and release acceptance are still outstanding.

The Gateway targets the current
[2026-07-28 MCP specification](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports)
and forwards `Mcp-Method` / `Mcp-Name` metadata headers. No legacy MCP
transport compatibility or protocol translation is promised or implemented. An OAuth-enabled
public MCP resource must expose proper protected-resource metadata and
`WWW-Authenticate` challenges for the **external canonical MCP URL**, not
for device-local `127.0.0.1`. The external authenticated boundary and
separately protected downstream target must never share tokens by default.

## HTTP/MCP handling and minimum safeguards

- Preserve HTTP method, relative path/query, request/response headers,
  HTTP status, and body. Support streamed/SSE responses needed by local MCP
  Streamable HTTP servers. Test the MCP client and server versions actually
  in use; do not confuse protocol-level MCP sessions with `ProxySession`.
- Do **not** expose an unauthenticated route merely because a client opted in.
  Reuse RDC caller authentication and **existing device-level access** for
  every HTTP gateway call; no new authorization hierarchy. A session ID or
  predictable URL does not replace authentication.
- Only a literal device-loopback address may be used; do not accept remote
  URLs, DNS names that could rebind, alternate schemes, or redirects to
  external/other local addresses. Parse and normalize relative paths and
  avoid leaking device-local credentials, request bodies or tokens in logs.
- Never forward an RDC bearer token automatically as the downstream service's
  `Authorization` credential. Local services requiring authentication must
  be configured separately; the proxy does not create a new auth provider.
- Apply bounded request/response buffering, timeouts, streaming backpressure
  and cancellation; no raw TCP CONNECT or arbitrary port scanning. If a
  response is interrupted, do not automatically repeat potentially
  side-effecting HTTP requests such as POST.
- An inactive proxy route can remain registered while its auxiliary WSS is closed after **five minutes** without useful traffic or a live stream. HTTP/SSE streams must obey a separate bounded liveness policy; transport ping/pong alone must not prolong proxy activity. A subsequent valid request triggers a fresh auxiliary dial, **not** a new device enrollment or manual agent step. Multiple local ports and proxy sessions share one auxiliary WSS.
- If the loopback HTTP server is stopped, return a bounded HTTP gateway error for that request; do not terminate control WSS or other file/proxy streams. On the next actual request, reconnect to the local service normally. See [auxiliary channel contract](data-channel.md#httpmcp-reverse-proxy-behavior) for channel lease lifetime, cancellation and failure races.

The first MVP implementation is a **plain HTTP reverse proxy**, not an MCP
client or tools discovery engine. A generic HTTP API can return documented
methods/data, while an actual local MCP server can be accessed by an external
MCP-compatible host. Browsing rendered GUI screens and desktop interaction
are separate, later features.

## Acceptance checks

- Launch without the switch: client advertises no proxy; server refuses
  proxy methods and gateway requests, no local HTTP connection occurs.
- Launch **with** the switch: current control WSS advertises proxy; authenticated
  device-authorized caller can register a route, lazily open auxiliary WSS on first use and reach an HTTP
  loopback service; unrelated terminal/file sessions work. gRPC compatibility is deferred, not silently claimed.
- Restart without the switch: previously available proxy routes close or
  become unavailable; server stops advertising proxy access; no stale
  long-lived route silently continues.
- Two AI agents with normal device access can use the same management
  context; no separate proxy grant, approval or group membership is required.
  Unauthorized users cannot access the device or its proxy.
- Attempting a remote/LAN destination, redirect outside loopback, missing
  session ID or expired device connection fails safely. Verify request size,
  output streaming/cancellation and no automatic unsafe POST replay.
- Local MCP `initialize`, `tools/list` and `tools/call` work through the HTTP gateway
  for the actually supported MCP version, including appropriate SSE/streaming, while the data socket is shared with independent file transfers. Five-minute idle sleep and later re-wake are verified without dropping the registered route.

No new source code, CI workflow, infrastructure deployment or authentication
service is authorized by this design change alone.
