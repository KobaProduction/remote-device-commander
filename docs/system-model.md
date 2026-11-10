# Remote Device Commander — MVP entity model

**Status:** design proposal for [Issue #2](https://github.com/KobaProduction/remote-device-commander/issues/2), not implemented. This document owns the **conceptual entities, relationships and application-level semantics**. See [architecture](architecture.md), [protocol](protocol.md), [security](security.md) and [HTTP proxy](http-proxy.md) for their respective contracts.

## System boundary

A device runs one RDC client process and initiates an outbound authenticated connection to the RDC server. Authenticated MCP consumers/AI agents use the server to manage explicit terminal sessions, file transfers, and — **only when enabled on the device at startup** — device-local HTTP proxy sessions. One access context can be used by multiple authorized agents without introducing a new authorization subsystem.

```mermaid
flowchart LR
    AI["AI agents / MCP clients"] --> S["RDC server"]
    IDP["External OIDC provider"] --> S
    S <-->|"outbound gRPC or WSS + Protobuf"| C["RDC device client"]
    C --> T["Terminal sessions"]
    C --> F["File transfers"]
    C -.->|"opt-in only"| P["Local HTTP / MCP service"]
    classDef outside fill:#dbeafe,stroke:#2563eb,color:#1e40af,stroke-width:2px
    classDef client fill:#fef3c7,stroke:#d97706,color:#92400e,stroke-width:2px
    classDef resource fill:#dcfce7,stroke:#16a34a,color:#166534,stroke-width:2px
    class AI,IDP,S outside
    class C client
    class T,F,P resource
```

## Entities and identities

| Concept | Purpose | Owner |
| --- | --- | --- |
| `Principal` | Authenticated human or MCP-consuming service/AI client identity. No local password directory. | External identity source; server verified reference |
| `AccessGrant` | Existing permission for a principal to use a **device**. No device groups or proxy-specific grants in MVP. | Server |
| `Device` / `DeviceIdentity` | Stable enrolled device identity and device-bound credential. | Server registry / client protected identity |
| `ClientRuntime` | One running instance of the **RDC program on the device**; `boot_uuid` changes after restart. Not an AI agent or user. | Client |
| `Connection` | Outbound connection, negotiation, heartbeat and reconnect. Separate from any terminal session. | Client + server runtime |
| `AccessSession` | Optional shared **management context** for one device, allowing several agents already authorized for that device to reference the same resources. No separate membership/role/grant system. | Server |
| `TerminalSession` | One interactive terminal/process with explicit `terminal_session_uuid`; several may coexist. No default terminal selection. | Client process state; server projection |
| `FileTransfer` | One upload/download with explicit `transfer_uuid`, which is **not a file ID**. | Client I/O state; server projection |
| `ProxySession` | One HTTP route to a device-local target, identified by `proxy_session_uuid`; can only exist if the device client enabled HTTP proxy at launch. | Server route / client stream |
| `Operation` | Optional internal record of long-running or uncertain execution and its result, useful for deduplication/reconnect. **Not** a generic `Action` entity or command registry. | Server |
| `AuditEvent` | Minimal record of important action and caller, without raw command/output/credential content. | Server |

The local HTTP target (loopback address, port, and path) is a **value in the proxy request/session**, not an independently approved `HttpEndpoint` entity. HTTP requests and terminal commands are **typed method inputs**, not entities. `DeviceGroup`, `Action`, `ActionRequest`, `PublishedHttpRoute` and per-proxy access policies are **not part of MVP**.

### Relations (not database tables)

```mermaid
flowchart TB
    U["Principal"] --> A["AccessGrant"]
    A --> D["Device"]
    U --> X["AccessSession"]
    X --> D
    X --> TS["TerminalSession"]
    X --> FT["FileTransfer"]
    X --> PS["ProxySession"]
    PS --> H["Local HTTP / MCP target"]
    D --> CR["ClientRuntime"]
    CR --> CN["Connection"]
    CR --> TS
    CR --> FT
    CR -. "only if startup flag enabled" .-> PS
    X --> O["Operation (when needed)"]
    O --> AU["AuditEvent"]
    classDef identity fill:#fce7f3,stroke:#be185d,color:#831843,stroke-width:2px
    classDef server fill:#dbeafe,stroke:#2563eb,color:#1e40af,stroke-width:2px
    classDef session fill:#dcfce7,stroke:#16a34a,color:#166534,stroke-width:2px
    classDef local fill:#fef3c7,stroke:#d97706,color:#92400e,stroke-width:2px
    class U,A identity
    class D,X,O,AU server
    class TS,FT,PS session
    class CR,CN,H local
```

An `AccessSession` may reference several terminal sessions, transfers, and proxy sessions. Different AI agents can use that context **only while each has normal authorization for the device**. An access-session handle is not an authentication credential. Each terminal/file/proxy operation is independently addressed by its **own** typed UUID. For a shared terminal, readers use independent output cursors and concurrent input is serialized.

## Startup-controlled HTTP proxy capability

The **device client** is the authority for whether HTTP proxying is available:

- Default: **disabled**. Ordinary device connection, terminal and file features remain unaffected.
- Explicit future CLI switch: `rdc-client --enable-http-proxy` (proposed interface; **not implemented in the current bootstrap**). The operator enables it when starting the client on the device; there is no API/server command to turn it on remotely.
- During connection negotiation, the client advertises `http_proxy: true` only if this runtime switch is enabled and the build supports the feature. Otherwise it advertises false/omits it.
- The server exposes proxy methods for this device **only while** its current authenticated client connection advertises `http_proxy`. A request while disabled returns `CAPABILITY_DISABLED`; it cannot create a `ProxySession`.
- The device client **also checks the local startup flag** before opening a local HTTP connection, even if the server sends a request. Restarting the client without the flag disables proxying again. On disconnect, proxy requests stop; no silent fallback.
- **No extra proxy grant**, endpoint approval workflow, per-method roles, or automatic local-service discovery. Existing authentication and device-level access still apply to all RDC calls.

Enabling this flag deliberately gives already-authorized RDC callers the ability to contact **HTTP services bound to device loopback**. That includes potentially sensitive local admin APIs. To keep MVP small while preventing an unrestricted LAN/Internet proxy, requests cannot select arbitrary network targets: only `127.0.0.1` and `::1` with explicitly selected ports are in the MVP target scope. Expanding beyond loopback is a separate product decision.

[HTTP reverse proxy contract](http-proxy.md) describes its minimal methods, stream behavior and local target constraints.

## Main interactions

| Action | Input | Result |
| --- | --- | --- |
| Device connect | device identity, credential, capabilities including `http_proxy` if enabled | server records online status and current available capabilities |
| Create terminal | device/access context, shell/command | new `terminal_session_uuid` |
| Read/write/close terminal | explicit `terminal_session_uuid` | output/cursor, input acknowledgment, process state |
| Upload/download file | device/access context and path | new `transfer_uuid`, then chunks/progress/completion by that ID |
| Open HTTP proxy | device/access context, **loopback port**, optional base path | `proxy_session_uuid` when enabled, otherwise `CAPABILITY_DISABLED` |
| HTTP proxy request | `proxy_session_uuid`, method, relative path, headers, body | HTTP status/headers/body or SSE stream; no new access-grant workflow |
| Close HTTP proxy | `proxy_session_uuid` | release session/streams; independent terminal remains running |
| Query operation (if asynchronous) | `operation_uuid` | current state/result or explicit indeterminate outcome |

An HTTP MCP server on the device can be reached through the authenticated RDC gateway. A predictable device/port HTTPS route for an external MCP host may be exposed without creating a `PublishedHttpRoute` record; the exact address and supported MCP revision must be tested against the intended consumer. The gateway must not treat an opaque session ID or URL as a substitute for authenticating the caller.

## Reliability and acceptance boundaries

- Device identity survives reconnect; `ClientRuntime` boot ID and `Connection` generation distinguish process restarts from reconnects. Lost connectivity does **not** equal termination of an OS process.
- `Operation` stays optional as a **technical execution record** where deduplication and an uncertain result are material. A normal HTTP request need not create a durable Operation aggregate. Never retry an uncertain shell action or mutating HTTP POST automatically.
- A disabled proxy must never appear enabled in the server's device capabilities, create a proxy session, connect to a local HTTP service or remain active after a restart without the flag. Enablement is determined by current client runtime, not by persisted server settings.
- Test terminal/file behavior with proxy on and off. For the proxy-enabled case, verify loopback HTTP and local MCP requests, bounded streaming/SSE, cancellation and both gRPC/WSS device transports.
- Keep the security model limited to **existing** device authentication and server-side caller access. A caller authorized to use this device can use all features that its running client enabled. A caller not authorized for the device cannot use any of them.
- There is no implementation of these interactions yet. The bootstrap binaries only respond to `--version`. Continue architecture review through [Issue #2](https://github.com/KobaProduction/remote-device-commander/issues/2) before writing adapters or domain code.
