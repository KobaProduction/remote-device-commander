# Device HTTP reverse proxy and local MCP access

**Status:** MVP design proposal, not implemented; see [Issue #2](https://github.com/KobaProduction/remote-device-commander/issues/2). This document owns **HTTP proxy semantics and safety**, while the [system entity model](system-model.md) owns identities and relationships and [protocol](protocol.md) owns device transport and Protobuf wire encoding.

## Goal and scope

Make an explicitly approved HTTP service running **on an enrolled device**
reachable from an authorized remote consumer without opening a public inbound
port on the device. The RDC client connects outbound to the RDC server over
the existing authenticated gRPC or WSS device channel. The RDC server becomes
an authorized HTTP reverse-proxy gateway; it relays HTTP request/response data
over that channel to the local device client, which connects to its approved
local target. This is *not* a general outbound HTTP client or open forward proxy.

Primary use case: an MCP HTTP server runs at a local endpoint (such as
`http://127.0.0.1:<approved-port>/mcp`), and an authenticated MCP host can
connect through a **stable published RDC HTTPS route** independent of short-lived proxy sessions. Generic local HTTP APIs are also
supported, allowing agents to inspect authorized response statuses, headers
and bodies, or call documented API methods.

```mermaid
flowchart LR
    H["Authenticated HTTP / MCP host"] -->|"HTTPS, scoped proxy URL"| G["RDC HTTP gateway"]
    G -->|"authorized proxy_session_uuid"| R["RDC device stream router"]
    R <-->|"existing outbound gRPC / WSS"| A["RDC client"]
    A -->|"validated local origin"| L["Device HTTP / MCP service"]
    classDef outside fill:#dbeafe,stroke:#2563eb,color:#1e40af,stroke-width:2px
    classDef tunnel fill:#dcfce7,stroke:#16a34a,color:#166534,stroke-width:2px
    classDef device fill:#fef3c7,stroke:#d97706,color:#92400e,stroke-width:2px
    class H,G outside
    class R tunnel
    class A,L device
```

## Ownership and relationships

- `HttpEndpoint`: **server-owned policy reference** to one exact approved
  device-side origin and base path, with endpoint type `http` or `mcp_http`,
  supported methods, optional durable published route alias, target authentication profile and limits.
  On-device network resolution and request execution are client adapter
  responsibilities. Discovery/registration is an explicitly authorized
  control action, **not** implicit permission to scan all ports.
- `AccessSession`: **server-owned control context** scoped to a device,
  participants and rights. Several independently authorized MCP consumers
  may use it; every invocation is attributed to its actual principal. It
  is not a bearer authorization token and not a protocol-level MCP session.
- `ProxySession`: **server-owned limited-lifetime route**, identified by
  `proxy_session_uuid`, bound immutably to one device, access session,
  approved `http_endpoint_uuid`, allowed methods, and resource limits.
  Multiple sequential HTTP requests/response streams may use the same
  proxy session. It has its own lifecycle and is **not** a terminal session.
- `PublishedHttpRoute` (**endpoint publication metadata, not a new service**):
  operator-approved stable public path bound to exactly one registered
  `HttpEndpoint`. The caller authenticates separately; the gateway finds or
  creates an authorized `ProxySession` for that access context. Durable
  publication outlives one transient proxy session and allows an MCP host
  to save a stable HTTPS URL across device reconnects. Closing/revoking
  the publication disables new proxy sessions.
- `ProxyRequest`: **per-HTTP-request identity**, correlated to the proxy
  session, method, relative path/query, bounded headers/body and response
  stream/cancellation state. This is a request/stream record, not another
  global resource aggregate.
- `Operation`: durable audit/reconciliation identity for creating/closing
  a proxy session and significant HTTP actions. Request-level HTTP metadata
  can be tracked without storing sensitive bodies or complete URL queries.
- `TerminalSession`: when an operator starts a local HTTP/MCP server via
  an RDC terminal, the proxy endpoint may record that
  `terminal_session_uuid` as **optional provenance**. A proxy request
  never implicitly executes shell commands, and closing the proxy does not
  automatically terminate an unrelated terminal.

A device can have many `HttpEndpoint` registrations and `ProxySession`
instances; each proxy session targets **one** approved endpoint. A single
`AccessSession` can contain multiple independent terminal, transfer and
proxy sessions. Sharing the access context never grants a new participant
rights outside their own verified `AccessGrant`. Per-request response bodies,
credentials and cookie state must be scoped to the actual authorized caller
and not exposed to other session participants.

## First-release operations and explicit identifiers

| Semantic action | Required request | Result |
| --- | --- | --- |
| `ListHttpEndpoints` | authenticated principal, device/access scope | authorized endpoint summaries (no ambient port scan) |
| `RegisterHttpEndpoint` | permitted admin/operator, device, exact origin, base path, kind and policy | `http_endpoint_uuid` and configured scope |
| `OpenProxySession` | `access_session_uuid`, `device_uuid`, `http_endpoint_uuid`, requested limits | `proxy_session_uuid`, expiry and authorized proxy route |
| `ProxyHttpRequest` | `proxy_session_uuid`, HTTP method, relative path/query, permitted headers and body | status, response headers, bounded body or streaming handle |
| `ListProxySessions` / `InspectProxySession` | authenticated caller and access scope | only caller-authorized routes, lifecycle and safe metadata |
| `CloseProxySession` | `proxy_session_uuid` | idempotent revocation/close and active-stream cancellation |
| `PublishHttpEndpoint` / `UnpublishHttpEndpoint` | authorized operator, registered `http_endpoint_uuid` and publication policy | stable authenticated HTTPS route alias for external HTTP/MCP clients, or revocation |

These are *semantic application commands*. The external RDC MCP tool names
and exact DTOs are not yet frozen. Neither `ProxyHttpRequest` nor its
`proxy_session_uuid` can be used to invoke `TerminalSession` operations.
Terminal APIs always take `terminal_session_uuid`; file-transfer APIs always
take `transfer_uuid`. There is **no default terminal or proxy session**.

Two entry styles are separate:

- **RDC control APIs** invoke `ProxyHttpRequest(proxy_session_uuid, ...)` on a
  deliberately opened, time-limited session.
- **External HTTP/MCP client** uses a *durable published endpoint alias*,
  provisionally `https://<rdc-gateway>/services/<published-route-key>/<path>`.
  The gateway authenticates each caller and resolves the publication to
  an eligible scoped `ProxySession` internally; it does not require
  `proxy_session_uuid` in the third-party client's HTTP request. Device
  reconnect and ordinary session expiry must not force the MCP host to
  reconfigure its saved URL.

Both routes re-evaluate device, participant, publication, route and endpoint
grants **on every request and during long streams**. Identifiers are locators,
never permission by themselves. Public route shape and exact session-reuse
behavior remain subject to gateway/ChatGPT compatibility verification.

## Example: launch and access a local MCP service

1. Authorized AI agent/consumer opens or joins an `AccessSession` for
   the chosen `Device` with terminal and proxy privileges.
2. It creates a **new** `TerminalSession`, receives
   `terminal_session_uuid`, starts a chosen local MCP HTTP service and
   observes its output via that explicit terminal handle.
3. An operator or authorized control action registers/chooses an
   `HttpEndpoint` for the service's allowed host/port/base path.
4. The agent opens a `ProxySession` bound to the endpoint and receives a
   `proxy_session_uuid` for direct RDC proxy calls. An authorized operator
   can also publish a **stable HTTPS route alias** for the same endpoint.
5. An external MCP host connects to the published route using **supported MCP
   Streamable HTTP**. The RDC gateway validates its own OAuth
   audience/scope and forwards only approved HTTP semantics to the local
   MCP server. Optional MCP inspection calls (for example `tools/list`
   followed by `tools/call`) are **MCP client behavior**, not generic
   reverse-proxy service discovery.
6. Terminal execution, proxy lifetime and file transfer stay independent.
   The operator can close the proxy without killing the HTTP service,
   or terminate the terminal without assuming that a proxy response succeeds.
   An unreachable endpoint returns a typed unavailable result.

A generic HTTP endpoint does not guarantee introspection: it can return
status, documented routes, headers and body data. An authorized browser may
render HTML served through the publication, but relative URLs, CSP, redirects,
origin validation, authentication and cookies need explicit compatibility tests
before web UI rendering can be claimed supported. Running programs' GUI
screenshots/desktop interaction are separate future capabilities, not a
side effect of HTTP proxying.

## HTTP and MCP transport contract

- Preserve HTTP **method, relative path/query, safe request headers,
  request body, response status, response headers and streamed body**
  across server/device adapters. Reject unsupported schemes, methods and
  hop-by-hop/connection-specific headers; manage `Host`, `Forwarded`,
  `X-Forwarded-*`, `Origin` and cookies explicitly at the trust boundary.
- Stream large responses with **bounded, flow-controlled chunks** and
  per-request IDs. Support cancellation, client disconnect, distinct
  connect/header/idle deadlines, active-stream limits and clear partial
  response errors. Never buffer infinite SSE output in RAM.
- The first release targets HTTP/1.1 semantics (including POST and SSE
  response streams). Raw TCP tunneling, HTTP CONNECT to arbitrary hosts,
  TLS pass-through, WebSocket upgrade, and network-wide port scanning are
  **not** part of the MVP contract unless separately designed/approved.
- MCP 2026-07-28 uses stateless per-request POST, including mandatory
  `MCP-Protocol-Version`, `Mcp-Method`, and where applicable `Mcp-Name`
  headers; responses may be JSON or request-scoped SSE. It does **not**
  require an MCP transport session to be created by RDC. Older MCP
  Streamable HTTP revisions had different GET and `Mcp-Session-Id`
  behavior, which must be tested/negotiated explicitly rather than
  silently emulated by `ProxySession`.
- A proxy **does not automatically rewrite MCP JSON-RPC** or convert
  arbitrary HTTP services to MCP servers. If RDC offers an MCP-aware
  discovery/call facade later, it is a separate authorized use case.
- Carry request and trace correlation without treating trace headers or
  forwarded identities as credentials. A lost device connection can
  interrupt an in-flight HTTP response: do not automatically replay a
  potentially side-effecting POST. A **new HTTP request** may require
  caller decision and target-defined idempotency.

## Security requirements

1. **Positive allowlist**: register exact device-side scheme, host/IP,
   port and base path. Use preconfigured loopback service targets by
   default. Do not let a remote actor supply arbitrary URLs or
   dynamically shift a registered route to the rest of the LAN.
2. **SSRF/rebinding**: validate URI parsing, IPv4/IPv6, target resolution
   at connection time and after permitted redirects; reject unexpected
   redirects by default. Do not access metadata endpoints, Unix socket
   URLs, local file schemes or unapproved network segments.
3. **Per-request authorization**: ensure caller is authenticated to the
   RDC gateway, assigned to this access context and authorized for this
   endpoint and HTTP method. Record the actual invoking principal even
   if several agents share `AccessSession`. Revoke immediately for
   new requests; bound in-flight stream cancellation.
4. **Credential boundary**: never forward a bearer access token issued
   for RDC to a local MCP/service target. A downstream authenticated
   service needs its own scoped credential, explicit token exchange, or
   another separately approved authentication model. Protect
   `Authorization`, cookies and other secrets from logs and cross-user
   sharing.
5. **Gateway protection**: no unauthenticated public endpoint just
   because a proxy URL is hard to guess. Use TLS, bounded quotas, proper
   `Origin` and host validation, path normalization, stream caps,
   resource exhaustion controls and audited configuration changes.
6. **Device trust**: treat HTTP payloads from a local MCP server as
   untrusted tool content. Local service responses cannot expand
   permission scope or instruct the RDC control plane to execute shell
   commands on their own.
7. **Limited reach**: the capability is explicit `http_proxy`, separate
   from `terminal` and `files`. Restrict built/enabled/negotiated
   features in minimal clients and never silently enable proxying
   based on detected running services.

See the [OWASP SSRF prevention guidance](https://cheatsheetseries.owasp.org/cheatsheets/Server_Side_Request_Forgery_Prevention_Cheat_Sheet.html),
[MCP 2026-07-28 Streamable HTTP](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http),
[MCP security best practices](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/docs/docs/2026-07-28/tutorials/security/security_best_practices.mdx),
and [MCP authorization constraints](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization).

## Acceptance evidence before implementation is called complete

- Authenticated route to a loopback HTTP test service on approved Windows
  and Linux devices works over **both** authenticated device transports;
  no inbound network port is required on the device.
- Multiple simultaneous `ProxySession` routes and terminal sessions
  coexist without ID confusion; an explicit wrong/missing session ID is
  rejected. Two independently authenticated consumers can participate
  only through authorized `AccessSession` membership and scope checks.
- A local MCP server is accessible as an external MCP endpoint with the
  **actual selected client/SDK revision**; test JSON-RPC request/response,
  mandatory headers, `tools/list`, `tools/call` and streaming SSE
  response behavior where supported.
- Correctly reject unapproved endpoints, unregistered ports, URL
  traversal, DNS rebinding, redirects to other hosts, unauthorized
  callers, expired/revoked sessions and unsupported HTTP upgrades.
- Bounded streams, cancellation and connection failures preserve
  partial-response and indeterminate action semantics without unsafe
  automatic retries or leaked sensitive headers/bodies.
- Per-request audit attributes the actual actor, device, access session,
  proxy session, endpoint and result. Credentials and full response
  contents are not logged by default.

**Design gates not yet decided:** the exact durable-publication route/authentication
shape for ChatGPT/MCP hosts, downstream MCP OAuth delegation, endpoint
registration consent and revocation times, supported legacy MCP revisions,
and target-specific HTTP streaming limits. Record decisions and evidence
in [Issue #2](https://github.com/KobaProduction/remote-device-commander/issues/2);
do not invent implementation defaults to conceal them.
