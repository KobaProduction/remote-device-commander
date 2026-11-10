# Remote Device Commander: conceptual system model and contracts

**Status:** design proposal for owner and independent review (Issue [#2](https://github.com/KobaProduction/remote-device-commander/issues/2)), **not an implementation specification frozen for release**. This document captures the system-wide vocabulary, identity, relationships and behavioral contracts *before* writing domain/application crates. It is not evidence that the bootstrap implements any capability.

## Authority and scope

- This document owns the **conceptual entity model, invariants, ownership and use-case relationships**.
- [Architecture](architecture.md) owns deployed boundaries and dependency direction. [Protocol](protocol.md) owns private device transport and MCP wire decisions. [Security](security.md) owns the trust model; [platforms](platforms.md) and [stack](stack.md) own support targets and technology decisions. Avoid parallel copies of wire schemas or library manifests here.
- Existing project decisions: independent Rust product; outbound-only device connections; one self-hosted control server; standalone MCP and explicit Briareus integration; gRPC and binary WSS carrying the same Protobuf protocol; external OIDC/OAuth; SQLite by default and optional PostgreSQL; mandatory OpenTelemetry.
- **Working assumption for this phase:** model both service and device semantics without installing dependencies or creating code. Details below marked **proposed** must be reviewed against deployment and security acceptance. Unresolved issues remain in [Issue #2](https://github.com/KobaProduction/remote-device-commander/issues/2), not a second Markdown backlog.
- The closed [prototype PR #1](https://github.com/KobaProduction/remote-device-commander/pull/1) is **not** authoritative; do not retrofit the conceptual model to match its code.

## 1. Semantic model: what exists

**MVP scope:** direct device access only. `DeviceGroup` is explicitly excluded. The
**RDC device client** is a process on the device, not an AI agent. Its process
incarnation is called `ClientRuntime` (with `boot_uuid`). A different
server-owned `AccessSession` is an explicit *control context* for one device:
multiple authenticated MCP consumers/AI agents may participate in it, with
each call independently authorized. **One access session is not one user,
one process, one terminal, or an authentication token.**

Every created terminal, file transfer and HTTP proxy receives a **distinct
typed identifier**, and no terminal is selected implicitly. `Terminal` is a
capability/profile; `TerminalSession` is the concrete process.
`HttpEndpoint` identifies an explicitly approved service reachable from the
device (for example a loopback MCP HTTP server);
`ProxySession` is a short-lived, scoped route through the outbound device
connection. `Operation` tracks a requested action/result and does not
represent a session.

### MVP architecture (conceptual)

```mermaid
flowchart LR
    I["OIDC provider"] --> P["Principal"]
    M["MCP consumers / AI agents"] --> AS["AccessSession"]
    P --> G["AccessGrant"]
    G --> D["Device"]
    P --> AS
    AS --> D
    AS --> O["Operation"]
    O --> T["TerminalSession"]
    O --> F["FileTransfer"]
    O --> PS["ProxySession"]
    PS --> E["HttpEndpoint"]
    D --> C["ClientRuntime"]
    C --> L["Connection"]
    C --> T
    C --> F
    C --> E
    O --> A["AuditEvent"]
    classDef identity fill:#fce7f3,stroke:#be185d,color:#831843,stroke-width:2px
    classDef server fill:#dbeafe,stroke:#2563eb,color:#1e40af,stroke-width:2px
    classDef session fill:#dcfce7,stroke:#16a34a,color:#166534,stroke-width:2px
    classDef device fill:#fef3c7,stroke:#d97706,color:#92400e,stroke-width:2px
    class I,P,M,G identity
    class AS,D,O,A server
    class T,F,PS session
    class C,L,E device
```

### Relationships and cardinality

```mermaid
erDiagram
    PRINCIPAL ||--o{ ACCESS_GRANT : owns
    ACCESS_GRANT }o--|| DEVICE : authorizes
    PRINCIPAL ||--o{ ACCESS_SESSION : starts
    DEVICE ||--o{ ACCESS_SESSION : targets
    ACCESS_SESSION }o--o{ MCP_CONSUMER : admits_authorized
    DEVICE ||--o{ CLIENT_RUNTIME : runs
    CLIENT_RUNTIME ||--o{ CONNECTION : reconnects
    ACCESS_SESSION ||--o{ TERMINAL_SESSION : controls
    ACCESS_SESSION ||--o{ FILE_TRANSFER : tracks
    ACCESS_SESSION ||--o{ PROXY_SESSION : opens
    DEVICE ||--o{ HTTP_ENDPOINT : permits
    PROXY_SESSION }o--|| HTTP_ENDPOINT : routes_to
    ACCESS_SESSION ||--o{ OPERATION : records
    OPERATION ||--o{ AUDIT_EVENT : produces
```

A diagram edge indicates a conceptual relation, **not** an automatically
authorized call or a required SQL foreign key. `ACCESS_SESSION ↔
MCP_CONSUMER` is many-to-many: different independently authenticated
consumers can participate in one explicitly shared management context only
within the intersection of the session scope and each caller's current rights.
All resource handles are scoped to device and controlling access context;
participants do not gain permission by possessing a handle.

## 2. Entity and value-object catalog

| Concept | Identity and core fields (proposed) | Authority and lifetime | Invariants / relationships |
| --- | --- | --- | --- |
| `Device` | `device_uuid`, label, platform, enrollment state, capability inventory | **Server** registry, durable | Does not change on reconnect; IP/hostname are not proof |
| `DeviceIdentity` | `device_uuid`, protected key reference, enrollment metadata | **Client** persistent state | Proves possession of device-scoped key, never exposes private material |
| `ClientRuntime` | `device_uuid`, `boot_uuid`, client version, supported features | **Client** process incarnation | Replaces ambiguous `AgentInstance`; not an authenticated user/AI agent |
| `EnrollmentAttempt` / `DeviceCredential` | enrollment ID, credential reference, device, approval/revocation status | **Server** approval and public metadata; client stores secret key | No command delivery until authenticated approval |
| `Connection` | connection UUID, device, boot UUID, generation, transport | **Both** runtime; ephemeral | Outbound client channel and reconnection, never a user session |
| `Principal` | verified `issuer+subject`, human or service kind | External identity source, server reference | Represents caller identity, not a parallel password account |
| `AccessGrant` | principal, **device**, permissions, expiry/revision | **Server**, durable | No group target in MVP; deny by default |
| `AccessSession` | `access_session_uuid`, device, owner principal, authorized participants, expiry and scope | **Server** logical control context | Multiple independently authenticated AI agents may share; no inherited authorization |
| `CapabilitySet` / `TerminalProfile` | terminal/files/http_proxy; shell/resource constraints | Client advertises, server authorizes | Profile/capability, not a persistent terminal instance |
| `TerminalSession` | `terminal_session_uuid`, device, access session, boot, OS process reference, lifecycle, cursors | **Client** process truth, **server** projection | Multiple sessions per device/access session; explicit UUID on every action; bounded output cursors per reader |
| `FileTransfer` | `transfer_uuid`, device, access session, direction, path, size/hash, offset and state | **Both**, bounded lifecycle | Every upload/download uses explicit transfer UUID, separate from remote file identity |
| `HttpEndpoint` | `http_endpoint_uuid`, device, approved scheme/host/port/base path, kind `http`/`mcp_http`, optional stable published route alias | **Server** configured policy; **client** local address resolution | Explicit service allowlist; never an arbitrary agent-supplied URL |
| `ProxySession` | `proxy_session_uuid`, access session, endpoint, expiry, limits, state | **Server** route + client stream state | RDC proxy calls use proxy session ID; external HTTP/MCP client uses independently authorized stable published route |
| `HttpRequest` / `HttpResponse` | method, relative path, headers, bounded/streamed body, status | Exchange DTOs, not standalone entities | Same HTTP semantics carried through authorized reverse tunnel |
| `Operation` | `operation_uuid`, access session, caller, action, target resource, idempotency key and outcome | **Server**, durable | Every significant terminal/file/proxy action has independently trackable state |
| `Command` / `ActionRequest` | typed action and validated parameters | Immutable use-case input | Not a second command aggregate or an untyped JSON bag |
| `AuditEvent` | actor, device, access/session/operation references, outcome, timestamp | **Server**, retained | Identify invoking principal, not merely shared session owner |

`OutputSegment`, `DeliveryAttempt`, `OperationEvent`,
`ChunkAcknowledgement`, typed IDs and version/error/byte-range values remain
nested state/records or value objects with the same ownership and retention
constraints as the existing [protocol](protocol.md) and [security](security.md)
contracts. **Do not build an independent service for every row.**

### Consistency boundaries (proposed)

- **Device registry aggregate:** device approval/revocation and credential eligibility; direct per-device grants are separately checked policy bindings. A revocation must invalidate new dispatch even when connection state is cached.
- **Operation aggregate:** one operation UUID, immutable request identity, monotonic outcome and zero or more delivery attempts. Transactionally persist acceptance/changes and audit metadata. Keep command content outside default audit.
- **Terminal session aggregate:** one device/boot/session identity, monotonic retained output stream and process exit state on the client. Each authorized reader supplies its own output cursor rather than consuming a single global read pointer; concurrent input is serialized or leased with attributed, deduplicated input sequence. Server holds a projection and revalidates on reconnection; it cannot invent local OS outcomes.
- **File transfer aggregate:** explicit transfer UUID, immutable target/direction/declared integrity contract and bounded, contiguous verified progress. Client staging file and server metadata reconcile by transfer UUID.
- **Access and proxy sessions:** a control context is a scoped, revocable server-owned lifecycle, distinct from device runtime. Proxy sessions own no target service and can only refer to an approved endpoint. Grants remain separate from identity-provider user records.

The first implementation should create aggregates only when a transaction or a real invariant requires them; event streams, HTTP requests and command DTOs must not be made into independent services simply because they appear in the model.

## 3. Core state machines

| Model | Nominal transitions | Important guard / exceptional state |
| --- | --- | --- |
| Enrollment | `new → pending → approved → revoked`; also `pending → rejected/expired` | Operator approval is authenticated and audited; revoked credentials cannot silently re-enroll |
| Connection | `disconnected → connecting → authenticating → ready → disconnected` | Only verified server/device peers proceed; reconnect increments fencing generation; stale connection cannot dispatch |
| AccessSession | `created → active → expired/revoked/closed` | Each call rechecks principal/device/action; other participants never inherit rights |
| TerminalSession | `requested → starting → running → exited/terminated` | If process state cannot be recovered, mark `lost/unknown` rather than fabricating an exit; disconnected may remain running |
| Operation | `queued → dispatched → accepted → running → succeeded/failed/cancelled` | `indeterminate` after uncertain effect/crash; delivery ACK is not success; terminal state is separate from operation state |
| ProxySession | `requested → active → expired/closed/revoked` | Requests/streams fail closed on revoked scope or endpoint; HTTP session is distinct from MCP protocol session |
| FileTransfer | `created → active → verifying → completed` | `failed/expired/cancelled`; no complete state before file size/hash and atomic publication |
| AccessGrant | `active → revoked/expired` | Revalidate scope on every action; no implicit grant from identity-provider claims |

States are **conceptual**, not final database enums. Semantics matter more than naming. Return unchanged results for idempotent repeats and deterministic transition errors for illegal changes. Record client-local and server-observed timestamps distinctly; timeouts must never turn an unknown outcome into success.

## 4. What is not an independent entity

- `Terminal` is a **capability/profile**, not a permanent "terminal object" per device. `TerminalSession` is the identity-bearing runtime object.
- `Command` is an **immutable request** and may be embedded in `Operation`; no global "commands" table is necessary solely for naming.
- `User` is owned by the external identity provider. RDC retains verified external references and local access grants, not password/MFA lifecycle or a parallel user directory.
- `McpSession` is not an RDC resource identity. `AccessSession`, `TerminalSession` and `ProxySession` are explicit application handles, not transport sessions.
- `Online` is a transient verified connection observation; it is not approval and never bypasses access checks.
- `Action` is an extensible tagged operation kind, **not** an untyped JSON script or arbitrary remote procedure.
- A remote *file* has a path/metadata, while `transfer_uuid` identifies one upload/download attempt; they are not interchangeable.

## 5. Application contracts (technology-independent)

Every use case receives a **verified caller context**, a typed request, and a deadline; obtains current resource state; checks policy at the point of use; and returns a typed result or a stable structured error. Authentication and input shape validation occur at adapters, while domain invariants and authorization outcomes are enforced in the application/domain. Local OS execution cannot skip capability and policy checks solely because the server sent a valid Protobuf frame.

### Server-owned use cases

| Use case | Essential input | Success contract | Critical rejection / side effect |
| --- | --- | --- | --- |
| `RequestEnrollment` | client public identity, nonce/proof, metadata, expiry context | pending enrollment handle | malformed/replayed/expired proof rejected; no terminal operations |
| `ApproveEnrollment` | verified admin, enrollment ID, confirmed device binding | approved device credential eligibility | administrative permission required; event audited |
| `RejectOrRevokeDevice` | verified admin, device/enrollment ID, reason code | state revoked, active connection fenced, queued work denied | never turn revocation into mere UI flag |
| `ListVisibleDevices` | verified principal, optional filters | only authorized device summaries and effective capabilities | no leakage of other devices |
| `SetAccessGrant` | privileged admin, subject, device scope, action set, constraints | atomic grant revision and audit | only direct-device grants in MVP; unsupported scope denied |
| `ConnectDevice` | verified device proof, boot ID, supported versions and capabilities | fenced connection generation and negotiated limits | unapproved, revoked, incompatible or invalid key rejected |
| `CreateAccessSession` / `JoinAccessSession` | authenticated caller, device, requested scope or authorized shared context | explicit `access_session_uuid`, bounded participant scope | join never bypasses current independent grant; no shared bearer token |
| `LeaveAccessSession` / `CloseAccessSession` | actor, `access_session_uuid` | revoke participation/close and stop new actions as policy requires | active subresources handled explicitly; no silent process termination |
| `SubmitOperation` | actor, device, operation kind, caller request key, typed arguments | durable operation handle, not a promise of execution | deny before enqueue; same scoped key and fingerprint returns the existing server-minted operation; changed request conflicts |
| `QueryOperation` | actor, operation ID | authorized state and redacted result/unknown outcome | re-check caller visibility and retention |
| `ReconcileOperation` | approved device, boot/generation and known local outcomes | agree on known outcomes, preserve unknown results | never unconditionally replay uncertain side effects |
| `ListTerminalSessions` | actor, device | only caller-visible session handles/status | never expose host PIDs as access handles |
| `StartTerminal` | actor, access session, device, allowed terminal profile, command parameters | operation handle and explicit `terminal_session_uuid` once spawned | permission, shell, cwd, env and limits validated |
| `WriteTerminalInput` / `ResizeTerminal` | actor, `terminal_session_uuid`, input sequence and bytes or dimensions | accepted bounded input / resize | concurrent writers are ordered/leased and audited separately; check current session rights |
| `ReadTerminalOutput` | actor, `terminal_session_uuid`, cursor and bounded max length | bytes + next caller cursor + EOF/gap info | readers are independent; gap explicit, not silently truncated |
| `TerminateSession` | actor, `terminal_session_uuid`, termination policy | command outcome after OS confirmation and process reaping | same session must not accidentally target a recycled PID |
| `BeginTransfer` / `TransferChunk` / `FinishTransfer` | actor, access session, device, path, direction, size, digest, offsets and bytes | explicit `transfer_uuid` / verified progress / published file | root/symlink/overwrite/quota/integrity checks |
| `CancelTransfer` | actor, `transfer_uuid` | safely aborted transfer with cleanup plan | completed publication is not silently rolled back |
| `ListHttpEndpoints` / `RegisterHttpEndpoint` | actor, device, approved local origin and policy | authorized `http_endpoint_uuid` | no ambient port scan or arbitrary URL |
| `OpenProxySession` | actor, `access_session_uuid`, `http_endpoint_uuid` | `proxy_session_uuid` for RDC control/API calls | endpoint and method rights must be granted |
| `ProxyHttpRequest` | actor, `proxy_session_uuid`, method, relative path, HTTP body | bounded HTTP response or streamed result | enforce endpoint/method/path, never silently replay unsafe POST |
| `PublishHttpEndpoint` / `UnpublishHttpEndpoint` | privileged actor, `http_endpoint_uuid`, publication policy | stable authenticated HTTPS alias for external HTTP/MCP host | alias remains independent of ephemeral proxy-session lifetime |
| `InspectProxySession` / `CloseProxySession` | actor, `proxy_session_uuid` | safe route metadata or closed route | revoke in-flight streams on bounded policy |

Terminal, file and HTTP proxy operation methods are *semantic names*, not finalized MCP wire tool names. The existing [MCP compatibility surface](protocol.md#mcp-terminal-surface) is authoritative for current proposed external naming. No application use case may infer user authorization merely from an authenticated device channel. **No default terminal session** is selected if an explicit session ID is absent.

### Client-owned use cases

| Use case | Inputs and preconditions | Required outputs / effects |
| --- | --- | --- |
| `InitializeAgent` | locally generated key and persistent device identity | load/create restricted identity; do not invent approval |
| `AuthenticateAndNegotiate` | configured server endpoint, server TLS validation, credential proof | authenticated, capability-negotiated connection |
| `ReceiveOperation` | typed envelope, authenticated server channel, current generation, operation ID | validate allowed capability and dedupe local operation identity before OS side effect |
| `StartLocalProcess` | authorized terminal profile, constrained command/cwd/env | OS child/PTY and durable session mapping to device/boot/session IDs |
| `PumpTerminalIO` | established session and bounded input/output streams | ordered byte cursors, backpressure, EOF and exit status |
| `TerminateLocalProcess` | owned session handle | terminate process tree and reap; record actual outcome |
| `StageTransfer` | approved path, transfer ID and metadata | confined temporary file or consistent download snapshot |
| `AcceptTransferChunk` | transfer ID, offset, bytes, integrity reference | validate/replay-check, durable progress acknowledgement |
| `CommitTransfer` | complete bytes, expected size/hash | verify and atomically publish, or fail without claiming completion |
| `ReconnectAndReconcile` | new connection generation and known local session/operation states | report authoritative local facts without rerunning unknown commands |
| `ApplyRevocation` | verified server policy update | reject new work, stop unauthorized delivery, handle existing work per documented policy |
| `ServeApprovedHttpRequest` | authenticated route/generation, approved endpoint, proxy and request IDs | execute bounded local HTTP request and stream status/headers/body via device channel |
| `CancelProxyRequest` | verified request/stream ID | close local stream and release quotas, without terminating unrelated terminal |

The client **does not** have a local copy of the server's global access-grant directory. It validates authenticated server authority and capability/OS constraints. The server is responsible for caller identity and target authorization; neither side treats the other as an unlimited privilege source.

### Example relationships in one terminal operation

```mermaid
sequenceDiagram
    participant M as MCP consumer
    participant S as RDC server
    participant D as Device agent
    participant OS as OS PTY
    M->>S: StartTerminal(access session, device, profile, request key)
    Note over S: Verify caller + grant + capability
    S->>S: Persist Operation + audit
    S-->>M: operation_uuid (queued)
    S->>D: Dispatch(operation_uuid, generation, typed request)
    D->>D: Verify server channel + deduplicate operation
    D-->>S: OperationAccepted
    D->>OS: Start approved shell / PTY
    OS-->>D: Process handle
    D-->>S: SessionStarted(device_uuid, boot_uuid, session_uuid)
    S->>S: Update operation and session projection
    M->>S: Read output(terminal_session_uuid, cursor)
    S->>D: Read output cursor
    D-->>S: Bounded bytes + next cursor or OUTPUT_GAP
    S-->>M: Authorized bounded result
```

An enrollment flow precedes this: the agent generates persistent device identity/key → requests enrollment with bounded proof → an authenticated operator approves → the server binds and issues appropriate device-scoped credential state → only then can authenticated connection negotiation and dispatch occur. **An observed online device is not necessarily approved.**

On reconnect the agent keeps its device identity but presents a fresh connection generation (and a new boot ID only after agent restart). The server fences stale delivery, asks for authoritative local operation/terminal/transfer/proxy state, reconciles known results and reports unknown effects rather than implicitly starting a second process. A separate file transfer follows `BeginTransfer → verified chunks/acks → hash verification → atomic publication` with its own `transfer_uuid`. An HTTP proxy targets an approved local service via `proxy_session_uuid` for RDC control calls; external MCP hosts use a separately authorized stable published endpoint alias. Neither shares or substitutes a terminal session ID; see [HTTP reverse proxy](http-proxy.md).

## 6. Interface and protocol boundaries

Four separate boundary contracts must be maintained; a single shared DTO across all boundaries would couple unrelated protocols.

| Boundary | Format, responsibility | Not allowed to leak across |
| --- | --- | --- |
| MCP consumer ↔ RDC server | Standard MCP JSON-RPC/JSON Schema over authorized HTTPS; tools operate on explicit stable handles | Private Protobuf framing, OS PIDs, credential material, ORM models |
| RDC server ↔ device agent | Two interchangeable adapters: gRPC bidirectional streaming and WSS binary frames; **one versioned Protobuf envelope schema** | MCP JSON requests or provider-specific IAM models |
| RDC HTTPS gateway ↔ remote HTTP/MCP host | Authorized HTTP reverse-proxy URL; preserves approved HTTP/MCP request/response and streaming semantics | Caller identity never becomes local device credentials; proxy ID is not authorization |
| RDC server ↔ external identity provider | OIDC/OAuth discovery and token verification; optional SCIM user directory/provisioning adapter | Provider SDK types, passwords/MFA state and provider-specific roles in the RDC domain |

**MCP specification compatibility requirement (review on 2026-11-10).** The published [MCP 2026-07-28 specification release](https://blog.modelcontextprotocol.io/posts/2026-07-28/) removes protocol-level sessions and the initialize handshake; requests are stateless, carrying protocol/capability metadata, while durable application state is addressed by explicit handles. Its Rust SDK support is reported as beta in the release notes. Do not assume every current ChatGPT/Briareus consumer has upgraded: **verify the actual target client and Rust SDK** before freezing a wire version; if legacy support is needed, isolate it in the MCP adapter. A terminal session always remains an RDC domain resource, independent of the MCP protocol revision. These newer MCP facts do not imply our bootstrap already supports either revision.

### Proposed private device envelope (semantic contract, no field numbers yet)

```text
Envelope
  protocol_version: major/minor
  message_uuid: UUID                   # unique envelope instance
  device_uuid: UUID
  boot_uuid: UUID                      # agent incarnation
  connection_generation?: u64          # server-assigned; required after ServerWelcome
  operation_uuid?: UUID                # required for side-effecting work
  trace_context?: bounded W3C fields  # never authorization
  payload: oneof {
    DeviceHello, ServerChallenge, DeviceProof, ServerWelcome,
    Heartbeat, DeviceCapabilities, RevocationNotice,
    DispatchOperation, OperationAccepted, OperationProgress,
    OperationOutcome, OperationStatusQuery, OperationStatusSnapshot,
    SessionStarted, TerminalInput, TerminalOutput, TerminalResize,
    SessionExited, SessionTerminated,
    TransferOpened, TransferChunk, TransferAck,
    ProxyOpen, ProxyRequestHead, ProxyRequestChunk,
    ProxyResponseHead, ProxyResponseChunk, ProxyCancel, ProxyClosed,
    TransferVerified, TransferCommitted, TransferAborted,
    ResumeRequest, ResumeSnapshot, Error
  }
```

This is a **field-family design**, not a final `.proto` schema or a license to implement a homegrown cryptographic handshake. Exact authentication proof, replay protection, message sizes, field numbers, error variants and version transition rules must be reviewed before the first wire release. Removed Protobuf fields/names are reserved, and additive unknown fields are tolerated. One authoritative generated schema serves both transports.

**Envelope requirements:**
1. Reject unauthenticated messages, invalid version/generation, malformed IDs, unnegotiated capabilities and oversized payloads before executing commands.
2. Every side-effecting dispatch includes `operation_uuid` and immutable request identity. The public caller idempotency key is scoped to the caller/device/action and resolves to a server-minted operation UUID. `message_uuid` identifies transport framing, not idempotency; a duplicate message is not a new operation. The native mutation API should require a stable caller key; compatibility behavior without one must be documented and cannot promise safe automatic retry.
3. Do not conflate transport ACK, device acceptance, OS process start and completed effect. Each transition is separately represented and auditable.
4. Authentication and version/capability negotiation must complete before processing operations. Treat a reconnect as a new generation but preserve durable device and operation identity.
5. Propagate bounded trace context across server/device; trace headers are not a source of authority.
6. Apply byte limits, deadlines, bounded queues and flow control independently of long-running terminal sessions; no infinite logs, output cache or transfer staging.
7. A device channel loss means **unavailable**, not proof that a running process exited or an operation failed. Reconciliation must distinguish `known`, `not executed` and `indeterminate`.
8. gRPC and WSS must pass the same **application-level contract suite**. Transport-specific framing/keepalive failures have separate tests.

### Public MCP resources and actions

The compatible minimum is `list_devices`, `start_process`, `interact_with_process`, `read_process_output`, `list_sessions` and `force_terminate` (existing project requirement). For file operations, define bounded upload/download tools after validating the reference schemas. Introduce explicit access-session and proxy tools mapped to the separate [HTTP reverse proxy contract](http-proxy.md). All public terminal operations require `terminal_session_uuid` (no implicit default), mapped to internal device + boot + session identities. A compatibility `pid` argument may be supported only through a validated session mapping; a bare host PID cannot authorize an action.

Every MCP action response should have, where applicable: `operation_id`, `device_id`, `access_session_id`, explicit `terminal_session_id`, `transfer_id` or `proxy_session_id`, `state`, bounded output/progress, `retryable`, and a stable `error.code` plus typed details. Actual MCP JSON Schema naming and field requirements belong to the future boundary adapter contract/fixtures, not copied manually into every domain module. Separate administrative enrollment/grant endpoints from general-purpose AI tool access.

## 7. Authorization, identity and isolation contracts

| Trust boundary | Required proof | Local decision |
| --- | --- | --- |
| Human operator → MCP/control API | External OIDC/OAuth; browser code+PKCE as supported, access token audience/issuer/expiry/signature or approved introspection | Map verified `(iss, sub)` to exact device and allowed operation; separate admin rights |
| Briareus → RDC server | Authenticated explicit **service identity** with configured scope | Enforce service grant to devices/actions. Forwarded user IDs are audit context only without verifiable delegation |
| Device agent → RDC server | Server-verified device-specific credential bound to device key, TLS | Check enrollment/approval, revocation and current generation |
| RDC agent → configured server | Verified TLS server identity; authorized enrollment/rotation proof | Never fall back to insecure TLS or accept commands from an untrusted host |
| RDC agent → OS | Effective local OS account, allowed shell/cwd/file roots, capabilities, resource limits | Terminal access is **not a sandbox**; file-root policy cannot confine arbitrary shell commands |

The identity provider (e.g. configured ZITADEL) owns human accounts, MFA and credentials. RDC may cache only user display metadata and `issuer + subject` references. Provider directory/provisioning (standard SCIM where supported) is a **separate optional port** from authentication/token verification; lack of provider administration must not disable login.

Policy evaluation is **deny by default** and depends on verified principal, target, action, resource scope and capability. Resource lists and error responses must not reveal devices outside an actor's visibility. Redact tokens, keys, command content, file paths/payload and terminal output from default logs. Administrative approvals, grant changes and revocations generate durable audit events. Revocation propagation and already-running command policy need explicit bounded guarantees, not best-effort undocumented behavior.

## 8. Error and result contract

A failure crosses all boundaries as **stable semantics**, not by parsing human-readable messages. The wire adapters map typed errors into their protocol-specific formats, preserving identity, scope and safe retry guidance. No error message discloses the existence of unauthorized resources or secrets.

| Error family | Semantics | Retry guidance |
| --- | --- | --- |
| `UNAUTHENTICATED` | Caller/device credentials absent, expired or invalid | Re-authenticate, do not repeat side effects |
| `PERMISSION_DENIED` | Authenticated principal lacks resource/action scope | Do not retry without policy change |
| `DEVICE_UNAPPROVED` / `DEVICE_REVOKED` | Device cannot accept commands | Await explicit authorized enrollment/recovery |
| `DEVICE_UNAVAILABLE` | No authenticated eligible connection | Safe to re-query state; do not infer operation outcome |
| `CAPABILITY_UNAVAILABLE` | Capability not built, enabled, negotiated or granted | Do not retry with same constraints |
| `PROTOCOL_UNSUPPORTED` | No compatible wire/schema version | Negotiate supported version or upgrade peer |
| `INVALID_REQUEST` / `PATH_DENIED` | Malformed, out of bounds, traversal/symlink escape or disallowed target | Fix request; never fall back to unrestricted path |
| `OPERATION_CONFLICT` | Same operation ID with different immutable request | Reject; do not replace prior record |
| `OUTCOME_INDETERMINATE` | Cannot prove whether side effect took place | Query/reconcile first; **never** automatic shell rerun |
| `SESSION_LOST` / `OUTPUT_GAP` | Process identity no longer recoverable or byte cursor evicted | Return explicit gap/loss metadata |
| `SESSION_REQUIRED` / `SESSION_NOT_FOUND` | Explicit terminal, transfer or proxy session ID is missing, expired or unavailable to caller | Provide correct authorized handle, never choose an ambient default |
| `PROXY_TARGET_DENIED` / `PROXY_TARGET_UNAVAILABLE` | Unapproved origin/HTTP method/redirect or unreachable local service | Do not fall back to unrestricted URLs; do not auto-retry mutating HTTP requests |
| `TRANSFER_CONFLICT` / `INTEGRITY_FAILED` | Invalid offset/duplicate mismatch or failed size/hash | Abort or re-negotiate transfer from safe point |
| `RESOURCE_LIMIT` / `DEADLINE_EXCEEDED` | Bounded capacity/deadline exceeded | Retry only if action state is known safe |
| `INTERNAL` | Sanitized unexpected failure | No disclosure of credentials, commands, output or filesystem content |

Result semantics are at least: `status`, `operation_uuid` where applicable, typed `data` or `error`, correlation ID, and explicit uncertainty/retryability. A synchronous MCP result may return an **operation handle** if work is ongoing; it must not report success for only queued/delivered work. HTTP proxy responses carry bounded status/headers/body or a stream with explicit request correlation; no automatic retry of unsafe HTTP methods. A terminal output query returns its own `cursor` and `eof` indicators regardless of the MCP request lifetime.

## 9. Cross-cutting requirements and acceptance evidence

These are **future product acceptance tests**, not claims about the current Rust bootstrap.

| Area | Required behavior / acceptance evidence |
| --- | --- |
| Identity | Enroll device with fresh key; approve by admin; reject unapproved, revoked, wrong-key and replayed attempts; test key rotation/recovery |
| Permissions | Deny unassigned principal; prove `(issuer,subject)` isolation; grant exact device/action; conceal inaccessible devices |
| Standalone/integration modes | Verify standalone OIDC access tokens have correct audience; authenticate Briareus as a scoped service without second user login; reject untrusted forwarded identity |
| Protocol parity | Run identical operation/transfer state tests over gRPC and binary WSS; test unknown/additive Protobuf fields and incompatible major versions |
| MCP compatibility | Test supported actual consumer version(s), including current stateless MCP semantics where adopted; distinguish MCP request from terminal/session handle |
| Explicit control handles | Multiple terminal sessions, transfers and proxy sessions per access context; omitted or foreign resource ID fails; multiple agents re-authenticate within shared scope |
| HTTP/MCP reverse proxy | Approved local endpoint served through authenticated outbound device channel; status/headers/body and SSE preserved over both gRPC and WSS; unapproved hosts/ports blocked |
| Session lifecycle | Windows ConPTY and Linux PTY/process-group execution; explicit session identity under reused PIDs; stdin, terminal resize, exit codes, termination and child reaping |
| Reconnect | Drop connection during execution; verify bounded reconnect, fencing of old connection, session reconciliation and no duplicate side effect |
| Operation durability | Duplicate operation IDs (same vs changed request), crash before/after dispatch and before durable result, correct indeterminate outcomes and safe re-query |
| Terminal output | Ordered byte offsets, independent per-consumer read cursors, serialized/deduplicated multi-agent input, bounded retention, slow-reader backpressure and explicit output gaps; disconnect is not EOF |
| File transfer | Upload/download, concurrent operations, chunk duplication/corruption/reordering, offset bounds, expired state, snapshot changes, SHA-256 verification and atomic publish |
| Filesystem security | Traversal, symlinks, race conditions, restricted roots, overwrite controls, non-privileged execution and target-specific path semantics |
| Revocation | Bounded invalidation of active device channels and outstanding dispatch; explicitly documented policy for already-running processes |
| Operational limits | Measure and enforce concurrent sessions/transfers, output buffers, chunk sizes, timeouts, idle/active resources and transfer staging disk usage |
| Telemetry | Correlated server/device traces, metrics and OTLP logs; test redaction, bounded label cardinality, exporter outage and shutdown flush; no collector required to execute commands |
| Database | Verify atomic device/operation+audit transitions, migration forward/rollback strategy, SQLite WAL/locking behavior and optional PostgreSQL backend conformance |
| Target support | Runtime tests on supported Windows/Linux hosts; embedded support claimed only after actual ABI/libc/kernel/CPU and resource-budget evidence |
| Packaging | Client/server built independently with client free of server MCP/ORM/HTTP stack; version/profile/capability artifact metadata and reproducible build/CI |

**Quality gates for this design phase:** link every requirement to its owner, avoid fake implemented state, check entity multiplicities and failure cases, review with someone other than the author where independent acceptance is required, and record accepted/rejected decisions in Issue #2. Engineering implementation begins only after owner approval of the relevant slice.

## 10. Explicit decision gates before code or final wire schemas

The following decisions are **not silently settled** by listing entities:

1. **First product boundary:** exact minimal MCP tools, sessions and transfer behavior to be delivered as the first vertical slice, including latency and embedded budget targets.
2. **Device authentication:** selected standard key algorithm/credential format, enrollment challenge, key storage, rotation and re-enrollment recovery. No invented cryptography.
3. **Connection fencing/ha:** single active generation per device, persistency of generation across server crash, and whether the first release guarantees only one server instance.
4. **Session after disconnect/restart:** retention and process ownership, cleanup conditions, what a caller is allowed to resume, and explicit lost-state meaning.
5. **Side-effect retry policy:** which operations can be retried automatically, which require reconciliation and which can only return indeterminate; compatibility mapping for callers lacking an explicit idempotency key.
6. **Transfer limits:** approved roots, overwrite semantics, chunk and total sizes, free space, hash procedure, source-snapshot strategy, expiry and cleanup.
7. **Access model:** operator/service grants directly scoped to devices, shared access-session participant evaluation, per-action approval requirements, policy revision freshness and in-flight revocation behavior.
8. **MCP revision:** test real MCP clients against 2026-07-28 stateless semantics and the available Rust SDK; decide precisely if older compatibility is necessary.
9. **Persistence/telemetry budgets:** storage retention, audit durability, output cache policy, SQLite/PostgreSQL workload threshold, OTLP transport on constrained devices.
10. **Scope of later GUI features:** screenshot/input/clipboard excluded from initial minimal profile unless explicitly authorized and designed with separate capability gates. HTTP web pages can be proxied but browser rendering and full desktop automation are separate capabilities.

A value not yet evidenced or approved must stay a **design parameter**, not an arbitrary default in source. Capture decisions and acceptance evidence in [Issue #2](https://github.com/KobaProduction/remote-device-commander/issues/2) and reflect only durable accepted contracts in the owning docs.

11. **Proxy policy and interoperability:** approved local service origins, session lifetimes, HTTP methods, SSE/streaming, token audience separation, SSRF containment and actual MCP host compatibility as specified in [HTTP reverse proxy](http-proxy.md).

## 11. Source references

- Internal: [architecture](architecture.md), [protocol](protocol.md), [security](security.md), [development acceptance](development.md), [target platforms](platforms.md), [HTTP reverse proxy](http-proxy.md), [stack and telemetry](stack.md), [reference alternatives](references.md).
- Workflow: [New Project Playbook](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/playbook/new-project.md), [Software Engineering](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/software-engineering/README.md) and [Clean Architecture/DDD](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/software-engineering/clean-architecture-ddd.md).
- External protocol authorities: [MCP 2026-07-28 release](https://blog.modelcontextprotocol.io/posts/2026-07-28/), [MCP 2026-07-28 changelog](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/docs/specification/2026-07-28/changelog.mdx), [OpenID Connect Core 1.0](https://openid.net/specs/openid-connect-core-1_0.html), [Proto3 language specification](https://protobuf.dev/reference/protobuf/proto3-spec/).
