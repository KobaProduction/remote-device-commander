# Remote Device Commander: conceptual system model and contracts

**Status:** design proposal for owner and independent review (Issue [#2](https://github.com/KobaProduction/remote-device-commander/issues/2)), **not an implementation specification frozen for release**. This document captures the system-wide vocabulary, identity, relationships and behavioral contracts *before* writing domain/application crates. It is not evidence that the bootstrap implements any capability.

## Authority and scope

- This document owns the **conceptual entity model, invariants, ownership and use-case relationships**.
- [Architecture](architecture.md) owns deployed boundaries and dependency direction. [Protocol](protocol.md) owns private device transport and MCP wire decisions. [Security](security.md) owns the trust model; [platforms](platforms.md) and [stack](stack.md) own support targets and technology decisions. Avoid parallel copies of wire schemas or library manifests here.
- Existing project decisions: independent Rust product; outbound-only device connections; one self-hosted control server; standalone MCP and explicit Briareus integration; gRPC and binary WSS carrying the same Protobuf protocol; external OIDC/OAuth; SQLite by default and optional PostgreSQL; mandatory OpenTelemetry.
- **Working assumption for this phase:** model both service and device semantics without installing dependencies or creating code. Details below marked **proposed** must be reviewed against deployment and security acceptance. Unresolved issues remain in [Issue #2](https://github.com/KobaProduction/remote-device-commander/issues/2), not a second Markdown backlog.
- The closed [prototype PR #1](https://github.com/KobaProduction/remote-device-commander/pull/1) is **not** authoritative; do not retrofit the conceptual model to match its code.

## 1. Semantic model: what exists

A **device** can be a Windows/Linux host or another supported target. A **client agent** is a running program installed on that device, not an MCP consumer and not an AI agent. A **terminal** is a device capability plus a selected shell/PTY profile; a **terminal session** is a concrete, uniquely identified process instance. A **command** is immutable requested work; an **operation** is the durable identity/lifecycle of dispatch, execution and reconciliation (possibly with no executed side effect). A file transfer has a separate transfer identity and local transfer state. A **connection** is transient; a device identity must survive disconnections and agent restarts. An MCP transport/session is *never* a terminal session.

```mermaid
flowchart LR
    C["MCP consumer / Briareus"] -->|"MCP over HTTPS"| S["RDC server"]
    I["External OIDC / OAuth provider"] -->|"verified identity"| S
    P["Operator / service principal"] -->|"authenticated caller"| S
    S --> R["Device registry / grants"]
    S --> O["Operations / sessions / transfers"]
    S <-->|"Outbound client channel: gRPC or WSS + Protobuf"| A["RDC device agent"]
    A --> X["OS processes / PTY"]
    A --> F["Local files / transfer staging"]
```

### Relationships and cardinality

```text
ExternalIssuer 1 ── 0..N ExternalSubject (identity = issuer + subject)
Principal 1 ── 0..N AccessGrant ── 1 Device OR DeviceGroup
DeviceGroup 0..N ── 0..N Device (membership does not itself grant access)
Device 1 ── 0..N EnrollmentAttempt; 0..N CredentialVersion
Device 1 ── 0..N ConnectionRecord; at most 1 authoritative active generation
Device 1 ── 0..N TerminalSession; 0..N FileTransfer
Principal 1 ── 0..N Operation; Operation 1 ── 1 target Device
Operation 0..1 ── 1 target TerminalSession or FileTransfer; each session/transfer may have many operations
Operation 1 ── 0..N DeliveryAttempt; 0..N OperationEvent
TerminalSession 1 ── 0..N OutputSegment (bounded retention)
FileTransfer 1 ── 0..N ChunkAcknowledgement (bounded transfer state)
SensitiveAction/Denial 1 ── 1 AuditEvent; Device/Operation 1 ── 0..N AuditEvents
```

Cardinality is *conceptual*. These are not instructions to create one table or Rust struct per noun. Associations such as group membership, observations and read-only projections can be stored or derived as needed. Each durable identifier and relation has one named owner; multiple representations must have explicit reconciliation rules.

## 2. Entity and value-object catalog

| Concept | Identity and core fields (proposed) | Authority and lifetime | Invariants / relationships |
| --- | --- | --- | --- |
| `Device` | `device_uuid`, label, platform/architecture metadata, enrollment status, capability inventory | **Server** registry; durable | UUID does not change across reconnect; hostname/serial/IP are **not** proof of identity |
| `DeviceIdentity` | same `device_uuid`, key reference, enrollment credential metadata | **Client** protected persistent state | The client proves possession of its private key; secret material never appears in registry API |
| `AgentInstance` | `device_uuid`, `boot_uuid`, agent version, supported protocol range, local feature set | **Client** runtime, one per process incarnation | Restart creates a new boot identity; does not create a new Device |
| `EnrollmentAttempt` | `enrollment_uuid`, device, public-key binding, issued/expires times, approval decision | **Server**, auditable and expiring | No device commands until authenticated operator approval and confirmed key binding |
| `DeviceCredential` | `credential_uuid`, device, public key/certificate metadata, validity, rotation/revocation state | **Server** public metadata; **client** private key | Credential must be device-scoped, rotated/revocable, never a shared fleet secret |
| `Connection` | `connection_uuid`, `device_uuid`, `boot_uuid`, transport, negotiated version, generation, state | **Both** runtime; ephemeral, optionally observed server-side | Heartbeat/last-seen is observation, not authorization; stale connections must be fenced |
| `CapabilitySet` | supported terminal/files/optional features, protocol constraints and transfer limits | Client advertises; server **verifies** and records projection | Effective callable capability = built AND enabled AND negotiated AND authorized for this caller; never inferred from OS |
| `DeviceGroup` | `group_uuid`, label, device membership | **Server**, durable | A group is not an OIDC group and membership is not itself a permission |
| `Principal` | kind `human` / `service`, immutable `issuer + subject` / verified service identity | External identity provider; **server** holds scoped reference | Do not duplicate local password users; forwarded end-user identity is audit context unless delegated trust is verified |
| `AccessGrant` / `PolicyBinding` | principal, device/group target, allowed capabilities/actions, optional scope constraints | **Server**, durable and revocable | Explicit deny-by-default; separate terminal/file permissions from administration; evaluate at invocation |
| `TerminalProfile` | shell identifier, PTY support, cwd/env policy, resource and lifetime limits | **Server** policy + **client** available profiles | Not a spawned terminal entity; no shell path or arbitrary host command smuggled in as an unvalidated profile |
| `TerminalSession` | `session_uuid`, device, `boot_uuid`, profile, OS handle/PID (private), state, output cursors, timestamps | **Client** OS/process truth; **server** authorized projection | Session ID distinct from PID; ownership bound to device/boot; disconnect alone does not imply process exit |
| `Command` / `ActionRequest` | action kind, target, validated parameters, caller context, deadline | **Immutable input** to application use case; no separate aggregate by default | Request type is typed; authorization and validation precede dispatch |
| `Operation` | `operation_uuid`, device, caller, kind, optional caller idempotency key, immutable request fingerprint, state, result/error, deadline | **Server** durable execution/reconciliation record | Same scoped idempotency key/operation ID with changed fingerprint conflicts; acceptance is not execution success |
| `DeliveryAttempt` | attempt ordinal/identity, connection generation, dispatch/ack timestamps | **Server** operation child or audit record | Attempts cannot cause an uncertain shell side effect to be blindly replayed |
| `OperationEvent` | operation, stage, timestamp, stable error/outcome, correlation context | **Server** bounded timeline/audit | Monotonic observable progression; redact arguments/output/secret fields |
| `OutputSegment` | session, start/end byte cursor, bounded bytes, expiry/retention | **Client** buffered source; server may cache bounded projection | Contiguous bytes or explicit `OUTPUT_GAP`; duplicate/overlap rules defined; EOF distinct from disconnect |
| `FileTransfer` | `transfer_uuid`, device, direction, allowed path ref, expected size/hash, offsets, expiry, status | **Server** authorization/progress; **client** staging and I/O | Chunk range/length/integrity validated; atomic publish after digest; resume needs same source snapshot |
| `ChunkAcknowledgement` | transfer, offset/length, digest or verified chunk identity | **Client** and server reconciled progress | An ACK states a verified progress boundary, not just receipt of bytes in RAM |
| `AuditEvent` | event identity, subject/service, device, operation/action, outcome, time and trace IDs | **Server**, durable with retention | Administrative change and audit commit atomically; denied attempts are also audited; no raw secrets/content |

The **value objects**, not separate independent roots, include UUID-backed typed identifiers, `ExternalSubject(issuer, sub)`, `ClientRequestKey`, `Capability`, `OperationKind`, `OperationStatus`, `ErrorCode`, `OutputCursor`, `ByteRange`, `ContentDigest`, `TransportKind`, `ProtocolVersion`, `Deadline` and `PermissionScope`. Generate server-owned technical IDs at the owning boundary. A caller can supply a scoped **idempotency key** for retrying the same mutation; it is not allowed to assign a different operation to an existing key.

### Consistency boundaries (proposed)

- **Device registry aggregate:** device approval/revocation and credential eligibility; group membership and grants are separate aggregates with independently checked policy. A revocation must invalidate new dispatch even when connection state is cached.
- **Operation aggregate:** one operation UUID, immutable request identity, monotonic outcome and zero or more delivery attempts. Transactionally persist acceptance/changes and audit metadata. Keep command content outside default audit.
- **Terminal session aggregate:** one device/boot/session identity and monotonic output/exit state on the client. Server holds a projection and revalidates on reconnection; it cannot invent local OS outcomes.
- **File transfer aggregate:** immutable target/direction/declared integrity contract and bounded, contiguous verified progress. Client staging file and server metadata reconcile by transfer UUID.
- **Access grants:** scoped authorization bindings are separate from external provider user records. A global actor-to-Device graph is **not** one large aggregate.

The first implementation should create aggregates only when a transaction or a real invariant requires them; event streams, groups and command DTOs must not be made into independent services simply because they appear in the model.

## 3. Core state machines

| Model | Nominal transitions | Important guard / exceptional state |
| --- | --- | --- |
| Enrollment | `new → pending → approved → revoked`; also `pending → rejected/expired` | Operator approval is authenticated and audited; revoked credentials cannot silently re-enroll |
| Connection | `disconnected → connecting → authenticating → ready → disconnected` | Only verified server/device peers proceed; reconnect increments fencing generation; stale connection cannot dispatch |
| TerminalSession | `requested → starting → running → exited/terminated` | If process state cannot be recovered, mark `lost/unknown` rather than fabricating an exit; disconnected may remain running |
| Operation | `queued → dispatched → accepted → running → succeeded/failed/cancelled` | `indeterminate` after uncertain effect/crash; delivery ACK is not success; terminal state is separate from operation state |
| FileTransfer | `created → active → verifying → completed` | `failed/expired/cancelled`; no complete state before file size/hash and atomic publication |
| AccessGrant | `active → revoked/expired` | Changes take effect at bounded policy revalidation; no implicit grant from OIDC profile/groups |

States are **conceptual**, not final database enums. Semantics matter more than naming. Return unchanged results for idempotent repeats and deterministic transition errors for illegal changes. Record client-local and server-observed timestamps distinctly; timeouts must never turn an unknown outcome into success.

## 4. What is not an independent entity

- `Terminal` is a **capability/profile**, not a permanent "terminal object" per device. `TerminalSession` is the identity-bearing runtime object.
- `Command` is an **immutable request** and may be embedded in `Operation`; no global "commands" table is necessary solely for naming.
- `User` is owned by the external identity provider. RDC retains verified external references and local access grants, not password/MFA lifecycle or a parallel user directory.
- `McpSession` is not a resource identity. A `TerminalSession` must outlive an MCP request and can be addressed by explicit handle.
- `Online` is a transient verified connection observation; it is not approval and never bypasses access checks.
- `Action` is an extensible tagged operation kind, **not** an untyped JSON script or arbitrary remote procedure.

## 5. Application contracts (technology-independent)

Every use case receives a **verified caller context**, a typed request, and a deadline; obtains current resource state; checks policy at the point of use; and returns a typed result or a stable structured error. Authentication and input shape validation occur at adapters, while domain invariants and authorization outcomes are enforced in the application/domain. Local OS execution cannot skip capability and policy checks solely because the server sent a valid Protobuf frame.

### Server-owned use cases

| Use case | Essential input | Success contract | Critical rejection / side effect |
| --- | --- | --- | --- |
| `RequestEnrollment` | client public identity, nonce/proof, metadata, expiry context | pending enrollment handle | malformed/replayed/expired proof rejected; no terminal operations |
| `ApproveEnrollment` | verified admin, enrollment ID, confirmed device binding | approved device credential eligibility | administrative permission required; event audited |
| `RejectOrRevokeDevice` | verified admin, device/enrollment ID, reason code | state revoked, active connection fenced, queued work denied | never turn revocation into mere UI flag |
| `ListVisibleDevices` | verified principal, optional filters | only authorized device summaries and effective capabilities | no leakage of other devices/groups |
| `SetAccessGrant` | privileged admin, subject, resource scope, action set, constraints | atomic grant revision and audit | unsupported scope/privilege expansion denied |
| `ConnectDevice` | verified device proof, boot ID, supported versions and capabilities | fenced connection generation and negotiated limits | unapproved, revoked, incompatible or invalid key rejected |
| `SubmitOperation` | actor, device, operation kind, caller request key, typed arguments | durable operation handle, not a promise of execution | deny before enqueue; same scoped key and fingerprint returns the existing server-minted operation; changed request conflicts |
| `QueryOperation` | actor, operation ID | authorized state and redacted result/unknown outcome | re-check caller visibility and retention |
| `ReconcileOperation` | approved device, boot/generation and known local outcomes | agree on known outcomes, preserve unknown results | never unconditionally replay uncertain side effects |
| `ListTerminalSessions` | actor, device | only caller-visible session handles/status | never expose host PIDs as access handles |
| `StartTerminal` | actor, device, allowed terminal profile, command parameters | operation handle; later session handle after OS spawn | permission, shell, cwd, env and limits validated |
| `WriteTerminalInput` / `ResizeTerminal` | actor, session identity, bytes or dimensions | accepted bounded input / resize | session ownership and ongoing OS state rechecked |
| `ReadTerminalOutput` | actor, session, cursor and bounded max length | bytes + next cursor + EOF/gap info | gap must be explicit, not silently truncated |
| `TerminateSession` | actor, session, termination policy | command outcome after OS confirmation and process reaping | same session must not accidentally target a recycled PID |
| `BeginTransfer` / `TransferChunk` / `FinishTransfer` | actor, device, path, direction, size, digest, offsets and bytes | transfer handle / verified progress / published file | root/symlink/overwrite/quota/integrity checks |
| `CancelTransfer` | actor, transfer | safely aborted transfer with cleanup plan | completed publication is not silently rolled back |

Terminal and file operation methods are *semantic names*, not finalized MCP wire tool names. The existing [MCP compatibility surface](protocol.md#mcp-terminal-surface) is authoritative for current proposed external naming. No application use case may infer user authorization merely from an authenticated device channel.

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

The client **does not** have a local copy of the server's global access-grant directory. It validates authenticated server authority and capability/OS constraints. The server is responsible for caller identity and target authorization; neither side treats the other as an unlimited privilege source.

### Example relationships in one terminal operation

```mermaid
sequenceDiagram
    participant M as MCP consumer
    participant S as RDC server
    participant D as Device agent
    participant OS as OS PTY
    M->>S: StartTerminal(device, profile, request key)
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
    M->>S: Read result / output by explicit session handle
    S->>D: Read output cursor
    D-->>S: Bounded bytes + next cursor or OUTPUT_GAP
    S-->>M: Authorized bounded result
```

An enrollment flow precedes this: the agent generates persistent device identity/key → requests enrollment with bounded proof → an authenticated operator approves → the server binds and issues appropriate device-scoped credential state → only then can authenticated connection negotiation and dispatch occur. **An observed online device is not necessarily approved.**

On reconnect the agent keeps its device identity but presents a fresh connection generation (and a new boot ID only after agent restart). The server fences stale delivery, asks for authoritative local operation/session/transfer state, reconciles known results and reports unknown effects rather than implicitly starting a second process. A separate file transfer follows `BeginTransfer → verified chunks/acks → hash verification → atomic publication`, and never shares a terminal session ID.

## 6. Interface and protocol boundaries

Three separate contracts must be maintained; a single shared DTO across all boundaries would couple unrelated protocols.

| Boundary | Format, responsibility | Not allowed to leak across |
| --- | --- | --- |
| MCP consumer ↔ RDC server | Standard MCP JSON-RPC/JSON Schema over authorized HTTPS; tools operate on explicit stable handles | Private Protobuf framing, OS PIDs, credential material, ORM models |
| RDC server ↔ device agent | Two interchangeable adapters: gRPC bidirectional streaming and WSS binary frames; **one versioned Protobuf envelope schema** | MCP JSON requests or provider-specific IAM models |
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

The compatible minimum is `list_devices`, `start_process`, `interact_with_process`, `read_process_output`, `list_sessions` and `force_terminate` (existing project requirement). For file operations, define bounded upload/download tools after validating the reference schemas. All public terminal/session references must map to internal device + boot + session identities. A compatibility `pid` argument may be supported only through a validated session mapping; a bare host PID cannot authorize an action.

Every MCP action response should have, where applicable: `operation_id`, `device_id`, explicit `session_id` or `transfer_id`, `state`, bounded output/progress, `retryable`, and a stable `error.code` plus typed details. Actual MCP JSON Schema naming and field requirements belong to the future boundary adapter contract/fixtures, not copied manually into every domain module. Separate administrative enrollment/grant endpoints from general-purpose AI tool access.

## 7. Authorization, identity and isolation contracts

| Trust boundary | Required proof | Local decision |
| --- | --- | --- |
| Human operator → MCP/control API | External OIDC/OAuth; browser code+PKCE as supported, access token audience/issuer/expiry/signature or approved introspection | Map verified `(iss, sub)` to exact device/group and allowed operation; separate admin rights |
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
| `TRANSFER_CONFLICT` / `INTEGRITY_FAILED` | Invalid offset/duplicate mismatch or failed size/hash | Abort or re-negotiate transfer from safe point |
| `RESOURCE_LIMIT` / `DEADLINE_EXCEEDED` | Bounded capacity/deadline exceeded | Retry only if action state is known safe |
| `INTERNAL` | Sanitized unexpected failure | No disclosure of credentials, commands, output or filesystem content |

Result semantics are at least: `status`, `operation_uuid` where applicable, typed `data` or `error`, correlation ID, and explicit uncertainty/retryability. A synchronous MCP result may return an **operation handle** if work is ongoing; it must not report success for only queued/delivered work. A terminal output query returns its own `cursor` and `eof` indicators regardless of the MCP request lifetime.

## 9. Cross-cutting requirements and acceptance evidence

These are **future product acceptance tests**, not claims about the current Rust bootstrap.

| Area | Required behavior / acceptance evidence |
| --- | --- |
| Identity | Enroll device with fresh key; approve by admin; reject unapproved, revoked, wrong-key and replayed attempts; test key rotation/recovery |
| Permissions | Deny unassigned principal; prove `(issuer,subject)` isolation; grant exact device/action; ensure group membership alone does not grant access; conceal inaccessible devices |
| Standalone/integration modes | Verify standalone OIDC access tokens have correct audience; authenticate Briareus as a scoped service without second user login; reject untrusted forwarded identity |
| Protocol parity | Run identical operation/transfer state tests over gRPC and binary WSS; test unknown/additive Protobuf fields and incompatible major versions |
| MCP compatibility | Test supported actual consumer version(s), including current stateless MCP semantics where adopted; distinguish MCP request from terminal/session handle |
| Session lifecycle | Windows ConPTY and Linux PTY/process-group execution; explicit session identity under reused PIDs; stdin, terminal resize, exit codes, termination and child reaping |
| Reconnect | Drop connection during execution; verify bounded reconnect, fencing of old connection, session reconciliation and no duplicate side effect |
| Operation durability | Duplicate operation IDs (same vs changed request), crash before/after dispatch and before durable result, correct indeterminate outcomes and safe re-query |
| Terminal output | Ordered byte offsets, input sequence/replay deduplication, bounded retention, slow reader backpressure and explicit output gaps; disconnect is not EOF |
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
7. **Access model:** operator/service grants, group-scope evaluation, per-command approval requirements, policy revision freshness and in-flight revocation behavior.
8. **MCP revision:** test real MCP clients against 2026-07-28 stateless semantics and the available Rust SDK; decide precisely if older compatibility is necessary.
9. **Persistence/telemetry budgets:** storage retention, audit durability, output cache policy, SQLite/PostgreSQL workload threshold, OTLP transport on constrained devices.
10. **Scope of later GUI features:** screenshot/input/clipboard excluded from initial minimal profile unless explicitly authorized and designed with separate capability gates.

A value not yet evidenced or approved must stay a **design parameter**, not an arbitrary default in source. Capture decisions and acceptance evidence in [Issue #2](https://github.com/KobaProduction/remote-device-commander/issues/2) and reflect only durable accepted contracts in the owning docs.

## 11. Source references

- Internal: [architecture](architecture.md), [protocol](protocol.md), [security](security.md), [development acceptance](development.md), [target platforms](platforms.md), [stack and telemetry](stack.md), [reference alternatives](references.md).
- Workflow: [New Project Playbook](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/playbook/new-project.md), [Software Engineering](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/software-engineering/README.md) and [Clean Architecture/DDD](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/software-engineering/clean-architecture-ddd.md).
- External protocol authorities: [MCP 2026-07-28 release](https://blog.modelcontextprotocol.io/posts/2026-07-28/), [MCP 2026-07-28 changelog](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/docs/specification/2026-07-28/changelog.mdx), [OpenID Connect Core 1.0](https://openid.net/specs/openid-connect-core-1_0.html), [Proto3 language specification](https://protobuf.dev/reference/protobuf/proto3-spec/).
