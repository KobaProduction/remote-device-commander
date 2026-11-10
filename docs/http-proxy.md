# Device HTTP reverse proxy — opt-in MVP

**Status:** design proposal, not implemented. Neither bootstrap executable currently supports HTTP proxy or its launch switch. [Entity model](system-model.md) defines identity; [device protocol](protocol.md) defines the gRPC/WSS frames. This page defines **only** the HTTP proxy's startup behavior, minimal calls and safety boundary.

## Activation is controlled by the device client

The operator decides whether to expose local HTTP services **when starting the RDC client on the device**. Proposed launch syntax:

```text
rdc-client --enable-http-proxy
```

This is a **future CLI contract, not a command supported today**. If the switch is absent, HTTP proxy is **OFF**. A server-side setting, MCP method, remote agent or persisted endpoint cannot enable it. There is no runtime remote toggle.

1. On connection/reconnection, the client advertises `http_proxy: true` **only** if it was launched with the switch and the binary supports the feature. Otherwise it advertises false or omits it.
2. The server stores the **current connection capability**, not a permanent proxy permission on `Device`. When false/offline, it rejects `proxy_open`, `proxy_request` and HTTP gateway routes with `CAPABILITY_DISABLED` or `DEVICE_UNAVAILABLE`.
3. The client checks its own local flag again before each HTTP connection. It refuses proxied requests even if a misconfigured server dispatches one.
4. Restarting without the switch disables new proxy sessions; old proxy routes/streams are closed or invalidated. Reconnecting an enabled client renegotiates and allows new requests. A disconnect must not silently open an inbound listener.

**No proxy-specific access grants, endpoint approvals, roles or policy tables.** The RDC server continues to authenticate callers and verify their existing **device access**. An authenticated caller already allowed to use this device may use proxy functionality **if and only if the client enabled it**.

## Connectivity

```mermaid
flowchart LR
    M["Authorized HTTP / MCP client"] -->|"HTTPS"| S["RDC server"]
    S <-->|"Existing outbound gRPC or WSS"| C["RDC client"]
    C -.->|"requires startup switch"| H["Loopback HTTP / MCP service"]
    classDef outer fill:#dbeafe,stroke:#2563eb,color:#1e40af,stroke-width:2px
    classDef device fill:#fef3c7,stroke:#d97706,color:#92400e,stroke-width:2px
    classDef service fill:#dcfce7,stroke:#16a34a,color:#166534,stroke-width:2px
    class M,S outer
    class C device
    class H service
```

The server forwards approved HTTP requests through the existing outbound
device connection. The client makes an HTTP call to its **own loopback** service
and returns status, headers and response body/stream. No public inbound
device port or additional reverse-proxy daemon is required.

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

A `ProxySession` refers to one device + one chosen loopback target and has
its own identifier. It is **not** a terminal session or a file transfer.
Terminal operations require `terminal_session_uuid`; uploads/downloads
require `transfer_uuid`. Neither a remote file nor an HTTP method requires a
new global `Action` entity.

For a third-party MCP HTTP client that needs a saved URL, the RDC server can
expose a **deterministic authenticated gateway route** derived from device
UUID + loopback port + relative path, for example:
`https://<rdc-server>/devices/<device-uuid>/http/<port>/mcp`.
The server internally creates or reuses volatile proxy stream state as needed;
there is **no** separately approved or persisted `HttpEndpoint` or
`PublishedHttpRoute` entity. Exact public route shape and client compatibility
remain design/test items, not an implemented promise.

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

The first MVP implementation is a **plain HTTP reverse proxy**, not an MCP
client or tools discovery engine. A generic HTTP API can return documented
methods/data, while an actual local MCP server can be accessed by an external
MCP-compatible host. Browsing rendered GUI screens and desktop interaction
are separate, later features.

## Acceptance checks

- Launch without the switch: client advertises no proxy; server refuses
  proxy methods and gateway requests, no local HTTP connection occurs.
- Launch **with** the switch: current connection advertises proxy; authenticated
  device-authorized caller can open a proxy session and reach an HTTP
  loopback service over both gRPC and WSS; unrelated terminal/file sessions work.
- Restart without the switch: previously available proxy routes close or
  become unavailable; server stops advertising proxy access; no stale
  long-lived route silently continues.
- Two AI agents with normal device access can use the same management
  context; no separate proxy grant, approval or group membership is required.
  Unauthorized users cannot access the device or its proxy.
- Attempting a remote/LAN destination, redirect outside loopback, missing
  session ID or expired device connection fails safely. Verify request size,
  output streaming/cancellation and no automatic unsafe POST replay.
- Local MCP `tools/list` and `tools/call` work through the HTTP gateway
  for the actually supported MCP version, including appropriate streaming.

No new source code, CI workflow, infrastructure deployment or authentication
service is authorized by this design change alone.
