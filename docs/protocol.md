# Device protocol and MCP contract

The v1 Protobuf wire contract supports the implemented control WSS, terminal and native MCP operations, and **on-demand auxiliary data WSS** for file/HTTP multiplexing. Authenticated hosted ingress and scoped remote-device scenarios have been exercised; the exact revision, evidence and remaining limits belong to [independent acceptance #9](https://github.com/KobaProduction/remote-device-commander/issues/9) and [workspace #10](https://github.com/KobaProduction/remote-device-commander/issues/10). Structural wire validation alone does not establish physical-device acceptance. Field evolution and security decisions require reviewed versioned contracts.

See the [conceptual model](system-model.md) for device/client/server entities, application use cases and common error semantics. This document remains the owner of concrete transport and wire decisions. The [MCP 2026-07-28 specification](https://modelcontextprotocol.io/specification/2026-07-28) introduced stateless requests without protocol-level MCP sessions; **terminal sessions remain explicit RDC resources**. The native RDC surface uses the pinned official SDK and its verified consumers; exhaustive third-party schema parity and a legacy reference adapter are not product requirements. See [console-first scope](mcp-compatibility.md). Do not mistake the private gRPC/WSS connection lifecycle for MCP protocol sessions.

## JSON and Protobuf boundaries

The operator UI additionally uses a server-owned HTTP management API with OpenAPI-generated TypeScript contracts; [HTTP API ownership](http-api.md) defines generation and compatibility. This is a separate presentation over the same application ports, not a replacement for MCP or the private Protobuf device protocol.

MCP uses JSON-RPC and JSON Schema through the official Rust MCP SDK. Derive JSON serialization/deserialization and tool schemas from typed Rust boundary DTOs using Serde and Schemars. Validate constraints before invoking application ports; schema generation alone is not runtime validation.

The primary lightweight device connection uses **control WSS and lazy auxiliary WSS**, both with Prost-generated Protobuf. gRPC remains a deferred optional compatibility transport, not a dependency of the new two-WSS baseline. One versioned `.proto` source generates the message types used by client and server. Do not maintain separate handwritten device wire structs or an additional JSON device protocol. Generated types stay at adapters and map into domain/application models; no Protobuf dependency in the domain.

The JSON MCP schema and binary device schema serve different boundaries. They share application operations and explicit typed mappings, rather than forcing one transport model through the whole system. Protobuf decoding verifies encoding, not business constraints: validate message sizes, UUIDs, enum values, negotiated capabilities, offsets, paths, and permissions before execution. Preserve unknown-field compatibility instead of treating additive fields as invalid automatically. See [contract tooling](stack.md#typed-contracts-and-validation).

## Permanent device removal

A persistent client uses a separate WSS connection to `/device/v1/unregister`.
The server issues a fresh challenge with proof purpose 4. Only the matching
device key can retire its own registration. The server checks the current
revision, records revocation and invalidates routes before acknowledging
`unregistered`. An already retired identity can retry if acknowledgement
was lost. An absent registration needs no change. Neither control-channel
disconnect nor service stop triggers this operation.

## Primary transport: control WSS and on-demand auxiliary WSS

| Device connection | Lifetime | Typed traffic |
| --- | --- | --- |
| Control WSS | Held while the enrolled client is online | Current registered P-256 proof identity, heartbeat, commands, terminal I/O, file/proxy admission, status, cancellation and auxiliary-channel demand |
| Auxiliary WSS | Opens outbound only for authorized live file/HTTP data demand; sleeps when idle | Multiplexed binary transfer chunks and local HTTP/MCP request/response streams with separate flow control |
| gRPC adapter | Existing compatibility code, further feature parity deferred | Must not be silently advertised as supporting the new auxiliary lifecycle |

Both WSS connections use Coolify-terminated public HTTPS and independent P-256 signed challenges **before** Protobuf application envelopes. Each connection proves possession of the same approved, registered key; control and data challenges are purpose-separated and non-replayable. The auxiliary additionally binds to the currently authenticated control fence using a short-lived one-use demand nonce. Control commands never depend on the auxiliary socket's throughput. A failed auxiliary channel must not cause file bytes or proxy traffic to fall back onto control. See **[auxiliary channel contract](data-channel.md)** for exact admission, lifecycle, idle timers, race handling, loss/reconnect behavior and acceptance cases.

The existing `Envelope` carries control-plane version, message and operation identity and typed payloads. The **same** .proto source defines control-channel demand/status messages and a separately framed `DataEnvelope` with typed binary transfer and HTTP/MCP messages. Local integration tests exercise the auxiliary listener and client, including HTTP/SSE/MCP flows and negative admission checks. Scoped hosted acceptance also exercises terminal and binary file operations and opt-in loopback HTTP. See the acceptance Issues for exact coverage and remaining target-specific limits. Avoid additional JSON command bags or handwritten alternative schemas.

Negotiate protocol version, supported operations, transfer/message limits, and optional capabilities before accepting commands. Reject incompatible major versions clearly. Preserve Protobuf field numbers, reserve removed fields, and test older peer compatibility as schemas evolve.

## Reliability and limits

### Canonical resource and reconciliation contract

The following is a contract proposal to freeze with the first wire schema. Bind a routed message to device UUID, client boot UUID, connection UUID, a fresh server epoch UUID and serialized per-device connection generation. Only the current tuple may affect the active route. A server restart creates a new epoch and requires a fresh authenticated handshake; old/disconnected events cannot overwrite a newer route. Reconnect within one boot can reconcile known resources; boot change invalidates terminal/proxy handles. Transfer resume after restart requires a verified durable checkpoint, otherwise report non-resumable/expired state.

Application terminal commands always use `terminal_session_uuid`. Canonical output has monotonically increasing byte positions, retained-base position and explicit per-reader cursor; preserve UTF-8 decoding across chunks. PTY output is one channel; pipe mode may distinguish stdout/stderr. Output eviction produces `CURSOR_GAP`. Native callers supply independent explicit cursors, including callers sharing a principal; reads do not consume shared state. No legacy implicit new-output cursor or third-party host-call mapping is required. Transfer, terminal, proxy and operation identifiers remain distinct.

Separate accepted/running/completed/failed/cancelled/indeterminate outcomes. A delivery ACK does not prove execution, integrity completion or atomic file publication. A sequenced terminal launch is identified by the authenticated route and its nonzero `launch_sequence`, with the server-generated operation UUID used for reply correlation and retained replay comparison. The gateway allocates these values in outbound queue order and never rebinds an old operation to a new route. An identical retained launch returns its recorded outcome; changed identity or payload conflicts. A separately invoked native `create_terminal` has no idempotency-key field: each explicit creation allocates a new shell and must not be replayed automatically after an uncertain outcome. HTTP idempotency keys are a separate scoped boundary contract. An uncertain external mutation must not be automatically replayed after timeout/crash. Cancellation/revocation cannot roll back an already-started OS side effect.

Candidate stable failure families are `INVALID_ARGUMENT`, `UNAUTHENTICATED`, `ACCESS_DENIED`, `NOT_FOUND`, `DEVICE_UNAVAILABLE`, `CAPABILITY_DISABLED`, `SESSION_NOT_FOUND`, `STALE_CONNECTION`, `CURSOR_GAP`, `DEADLINE_EXCEEDED`, `RESOURCE_EXHAUSTED`, `OPERATION_CONFLICT`, `OUTCOME_INDETERMINATE`, `TRANSFER_CONFLICT`, `INTEGRITY_MISMATCH` and `INTERNAL`. Each has bounded typed non-secret details and a retry disposition. HTTP/MCP presentation maps these independently; display text is never parsed for behavior. Native file commands preserve typed device failures through the server: a refused no-overwrite publication returns `TRANSFER_CONFLICT`, not a transport outage; invalid paths, integrity mismatches and indeterminate outcomes retain their distinct meanings. Unrecognized or internal failures remain unavailable. Upload and download share the four-transfer device budget.

### Candidate measured bounds

These initial numeric budgets are analyst proposals, not approved production settings or implemented limits. Negotiate downward, enforce before allocation and freeze them with target/oversize/backpressure tests.

| Resource | Initial candidate |
| --- | --- |
| Serialized envelope / binary file chunk | 1 MiB / 256 KiB |
| Concurrent terminals / transfers / proxy streams per device | Configurable 1–10 (default 4) / 4 / 4 |
| Retained terminal ring per session | 4 MiB |
| Heartbeat / unresponsive timeout | 15 s / 45 s |
| Connected revocation propagation | At most 15 s; new dispatch denied immediately after revoke commit |
| Proxy body / headers / initial request idle budget | 1 MiB / 32 KiB / 30 s; separate long-lived SSE liveness policy |
| Active transfer progress stall | **10 s** candidate, per transfer (not refreshed by heartbeat) |
| Proxy warm idle / auxiliary handshake | **300 s** / **15 s** candidates, configurable |
| Expired upload temporary-state cleanup retention | 15 min candidate, distinct from active-transfer stall |

Server heartbeat responses optionally carry `processed_results`, a monotonic
count of final command-result frames accepted by the current route handler.
Clients omit the field; old servers leave it absent. It is not a count of
MCP invocations, successful OS effects or delivered MCP responses. Counters
reset on control reconnection; a queued response is not a server receipt.

Temporary disconnect does not itself kill client-owned children. The native terminal host maintains sessions locally, independently of WSS connectivity. It checks lifecycle state every 250 ms, reaps naturally exited managed children, and requests termination after 15 min without a successful terminal read, input, or resize. Listing/inspection and connection heartbeats do not renew the idle interval. Orderly shutdown closes owned sessions. The active limit is negotiated per device (1–10, default four); up to four additional completed sessions retain output for at most five minutes after exit when the output reader has drained. Capacity pressure may evict drained history earlier. The total stored-resource cap is fourteen, including completed sessions whose readers have not finished. Unix termination targets the verified owned child's process group while its leader remains unreaped; a process that deliberately escapes that group is not covered. Non-Unix whole-tree termination and escaped-descendant handling require separate acceptance. The bounded output ring remains in force. Launch replay history is separate from active terminal and completed-output capacity.

Temporary enrollment uses additive `DevicePairingRequest.temporary` (11) and `DevicePairingReply.temporary` (5). The client must receive matching lifetime acknowledgment before displaying an approval code. Temporary registration permits a single control connection, retires on disconnect and expires after 60 seconds without lease renewal; server startup retires prior temporary registrations. It cannot convert or relink a permanent registration. A retired identity cannot reconnect; audit/tombstone records remain, while active access and inventory visibility are removed. Permanent clients reconnect with bounded exponential backoff and jitter. Persist identity separately from connection identity. Resume only operations whose local state is known; a new connection does not imply a new terminal or a repeated command.

Scope `terminal_session_uuid` to device identity and client boot/incarnation identifier. **Every terminal control request requires its explicit terminal session UUID; there is no default session.** A recycled PID must never select a different process. OS PID is metadata only; the native MCP interface addresses explicit `sid`.

Track operation acceptance and outcome. A delivery acknowledgement is not execution success. `StartTerminal.launch_sequence` (field 5) is a nonzero, strictly increasing launch admission number within one authenticated route. Gaps are permitted; the gateway assigns it under the same lock as outbound queue admission. The device keeps a high-water mark and at most 128 recent outcomes, retained for five minutes and pruned on launch admission (capacity pressure may evict them earlier). A retained identical sequence, operation UUID and request returns the recorded outcome; a conflicting retained request is rejected. An older or equal sequence whose result is no longer retained returns `OUTCOME_INDETERMINATE`, never another OS launch. Repeated Welcome for the same route does not reset the journal. A newly accepted route starts a new sequence space; prior fenced messages are rejected, and uncertain mutations are never reissued with a new route or sequence. Existing terminal resources survive a same-boot reconnect as before. This is bounded replay protection, not exactly-once execution across crashes or deduplication of independent MCP invocations. Older clients can decode the additive field; updated clients reject launches missing the sequence before OS execution. Roll out the server before updating clients.

Use bounded output queues, chunk limits, concurrent terminal/transfer/proxy session limits, deadlines, and flow control. Keep transport liveness independent of long command execution. Multiple authorized consumers may read the same terminal independently using explicit per-reader cursors; concurrent input needs ordered sequencing or a control lease and per-caller audit. Output loss/retention expiry must be visible through cursor-gap errors. Disconnect behavior, session lifetime, and cancellation are explicit policy, not accidental adapter behavior.

## MCP terminal surface

The implemented native MCP profile (`rdc-native-v1`) uses familiar tool names and explicit, full UUID strings. The owner-approved public fields are `device_id` for all device-scoped tools and `sid` for terminal sessions. These replace the old native JSON fields `device_uuid` and `terminal_session_uuid`; the internal domain/wire UUID fields and HTTP API remain unchanged. No implicit default device, PID-based addressing, or legacy alias is provided.

| Tool | Required arguments | Optional arguments |
| --- | --- | --- |
| `list_devices` | None | None |
| `create_terminal` | `device_id` | `working_directory`, `timeout_ms` |
| `interact_with_process` | `device_id`, `sid`, `input` | `cursor`, `max_bytes`, `timeout_ms` |
| `read_process_output` | `device_id`, `sid` | `cursor` or `tail_lines`, `max_bytes`, `timeout_ms` |
| `list_sessions` | `device_id` | None |
| `force_terminate` | `device_id`, `sid` | None |

`create_terminal` starts an interactive shell (Windows `cmd.exe`, Linux `/bin/sh`) without accepting a user command. It returns a `sid` that must be supplied to `interact_with_process`, `read_process_output` and `force_terminate`; no operation implicitly creates a session. The terminal limit is configured per device and applied on the next authenticated client handshake, capped by the client's advertised capacity. Reducing the limit does not terminate running sessions.

Launch, interaction and output responses identify the session, report `state` (`running`, `exited`, `terminated`), observed `exit_code`, and output completion when known. A successful launch/input whose subsequent output query fails remains a successful mutation with its SID and a separate output error; do not retry an uncertain command automatically. Send a newline in input when required by the terminal program. Input is serialized on the authenticated device route using the client's last acknowledged sequence.

Output is text-first, with an explicit decimal-string `next_cursor` to pass unchanged to the next read. An omitted cursor on a read starts at zero; on interaction it selects the output position observed before input. Readers do not consume shared state. Partial UTF-8 characters are kept for the next page; invalid complete byte sequences include lossless Base64 and a lossiness flag. `tail_lines` selects 1–1000 recent lines within the byte budget and cannot be combined with a cursor. Reads default to 4096 bytes (range 4–8192); bounded tail truncation is explicit. Cursor eviction returns `CURSOR_GAP` with the retained base and output end. Output wait defaults to 1000 ms for terminal creation/interaction and zero for read, capped at 3000 ms; the transport request budget is separate, and waiting never imposes a command execution deadline.

`TerminalSession` adds optional wire fields `input_sequence` (7) and `output_complete` (8). Older peers may omit both; listing/reading still works with unknown completion, but interactive input is rejected before dispatch when the acknowledged sequence is absent. New peers report completion only after the managed child is reaped and the PTY output reader has finished. The internal `terminal_session_uuid` and existing action field numbers are preserved.

The owner withdrew the legacy compatibility profile requirement. No `deviceId`/PID aliases or implicit line-offset adapter. Native scope is intentionally console-first; see [MCP scope](mcp-compatibility.md). The single additional diagnostic tool `get_usage_stats` reads account-owned retained server history and never dispatches a device command.

Windows uses an appropriate ConPTY adapter; Linux uses PTY/process-group adapters where available. Minimal environments without PTY support must advertise that limitation. Commands run with the client process's OS privileges; the service does not create a privilege boundary by itself.

## File transfer

MCP JSON tools may accept/return bounded Base64 chunks where the host has no binary/artifact transport. For supported hosts, a server-managed authenticated binary response/artifact stream avoids forcing the agent to drive each device chunk. Internally transfer Protobuf `bytes` over **auxiliary WSS**; never Base64-encode the private binary stream. See [on-demand auxiliary file sessions](data-channel.md#file-downloadupload-caller-ux).

Each transfer has a distinct **`transfer_uuid`**, not a file ID, plus direction, authorized path, declared size, bounded chunk size, offsets, progress acknowledgements, integrity metadata, and expiry. Requests after transfer creation must identify that transfer. Downloads need a consistent source snapshot or explicit failure when the source changes.

For uploads, write to a temporary file in the destination filesystem. Verify size and SHA-256 before atomic publication. Require explicit overwrite authorization. Resume from acknowledged offsets; repeated identical chunks are idempotent, conflicting chunks fail. Reject path traversal, symlink escapes from configured roots, invalid offsets, excessive sizes, and corrupt chunks. Remove expired/aborted temporary data under a configured retention policy.

The public binary tools are `upload_file` and `download_file`. Their JSON/Base64 bounds and exact input schemas are owned by the native MCP handlers; internal transfer chunks remain private. Ordinary file reads/writes/edits and search belong to the shell.

## HTTP reverse proxy to device-local services

The **device client controls proxy enablement at process startup**.
Without its explicit `--enable-http-proxy` switch, the client advertises
`http_proxy: false` or omits it.
The server reads current negotiated capabilities, returns
`CAPABILITY_DISABLED` for proxy methods when off, and cannot enable it
remotely. The client checks the local flag again before performing HTTP
I/O; startup without the flag always leaves it disabled. Reconnection
renegotiates the effective capability.

When enabled, `proxy_open(device_uuid, loopback_port, base_path)` creates
a `proxy_session_uuid`, `proxy_request(proxy_session_uuid, ...)` relays
HTTP requests and streamed responses, and `proxy_close(proxy_session_uuid)`
closes it. These are typed method contracts, not a generic `Action`
registry. There is no separate `HttpEndpoint` registration entity, no
published-route permission table, and no additional proxy-specific grant.

The selected new transport sends proxy session admission and control outcomes on **control WSS**, and binary HTTP/MCP headers, body chunks, SSE and cancellation on **auxiliary WSS**. The independent `DataEnvelope` is implemented on the auxiliary connection; gRPC stays compatibility-only rather than being extended automatically.
The only MVP device-side targets are explicitly selected **loopback ports**
on `127.0.0.1` or `::1`, never arbitrary external destinations.
The authenticated gateway URL exposes a device-local MCP Streamable HTTP
endpoint without separate endpoint publication state. [HTTP proxy](http-proxy.md#public-mcp-and-http-gateway-routes) owns the exact public route shapes and remaining interoperability limits.

See [device opt-in HTTP reverse proxy](http-proxy.md) for the single
startup switch, target restrictions, stream behavior and tests; [auxiliary data channel](data-channel.md) owns transport wake/sleep and mixed file/proxy demand.

## Contract verification

Run the behavioral contract against **control-only WSS** and **two-channel WSS**: handshake/version rejection, nonce/route binding, authorization, deduplication, process exit, output ordering, per-transfer stall and integrity, fairness/backpressure, concurrent file+proxy, loss/reconnect/revocation, default-off proxy, MCP POST/SSE and cancellation. Keep separate gRPC compatibility checks for any behavior still advertised by that adapter; do not claim parity for deferred features. See [auxiliary acceptance matrix](data-channel.md#loss-recovery-and-safety-matrix). These are acceptance requirements; executable test coverage and target-specific evidence are recorded in the owning test suites and acceptance Issues.


## Implemented C0 wire foundation

The authoritative v1 schema now lives in `shared/protocol/proto/rdc/device/v1/device.proto`; `rdc-protocol-wire` generates adapter-facing Prost DTOs and a descriptor from it. The crate has a Prost-only runtime dependency; Tonic bindings belong in the owning gRPC adapters, using this same source and external message mappings. `protoc-bin-vendored` 3.2.0 is a pinned build dependency and supplies actual `libprotoc 31.1`; it is not a device runtime or a global toolchain installation. Generated output is placed in Cargo OUT_DIR, not manually maintained.

Envelope decoding enforces the serialized-frame budget before Protobuf decode, required non-nil identities, major-version compatibility, server fence presence on routed frames, separate operation/resource/reader identities and chunk/offset bounds. Additive unknown fields remain decodable. These structural checks never authenticate a claimed device, compare a packet to the active route, authorize filesystem/terminal/proxy actions, or replace the application state machines. Actual routing must match every fence field against authenticated current state before side effects. Header/path/string and byte bounds are structural defenses; OS path containment and full HTTP policy remain adapter/application checks.

The initial local hard decode budgets are 1 MiB per envelope and 256 KiB per binary chunk; negotiation can lower them and cannot raise them. Their runtime/platform acceptance remains open. No private credentials or CSR material belongs in ordinary envelopes. Native transfer lifecycle remains separate from legacy text append. The generated module has only narrowly documented generated-code lint exceptions; handwritten validation and tests retain the strict workspace policy.


### C0 handshake, limits and stream dispositions

A signed-key-authenticated WSS peer whose initial Hello is rejected receives a transport-level failure (gRPC failed-precondition/status, or WSS protocol-error close 1002 as applicable). No server route fence is fabricated to send a normal routed Failure before Welcome. Accepted Welcome requires explicit capabilities and limits. Each offer is structurally capped at four terminal/transfer/proxy resources and 4 MiB retained terminal output; an enabled capability requires a positive corresponding count (disabled capabilities may offer zero, and a positive budget never enables a false capability). Terminal-enabled peers require positive retained output. Actual negotiation must select no more than either peer offer or local configured policy; the stateless decoder is not the negotiation state machine. These initial hard bounds require target measurements before broader support claims.

CommandAccepted means accepted/running only. CommandResult is final: completed has a success result, failed/cancelled/indeterminate has the corresponding typed Failure; cancelled and indeterminate errors use their own stable codes, and an indeterminate mutation never advertises automatic retry. Resume operation statuses follow the same failure/state invariants. Terminal events carry one consistent session UUID across their outer and nested payloads.

The existing **single-envelope v1 wire** expresses proxy requests with RequestProxy and continuing WriteProxyBody using explicit stream UUID, byte offset and end-of-body marker. The planned auxiliary WSS will split data frames from control admission without changing these semantic requirements. Each chunk is at most the negotiated binary chunk limit (hard maximum 256 KiB); the stream adapter must enforce aggregate body policy (initial 1 MiB), ordered offsets, backpressure, cancellation and expiry. Response head/body/completion use ProxyEvent. The client must construct the request against the selected literal loopback origin, parse an origin-form path/query without URL-join authority replacement, reject redirects outside the allowed target and recheck its local startup flag. Wire token/control/backslash checks are useful defenses, not proof of SSRF-safe HTTP execution.

## Private v1 structural consistency

These are normative single-message rules enforced by `rdc-protocol-wire`.
They are independent of peer authentication, authorization, current negotiated
capabilities, route lookup, stream sequencing, process lifecycle transitions,
path containment and real checkpoint verification, which remain application or
adapter responsibilities. A structurally valid message grants no authority.

| Message | Legal combinations |
| --- | --- |
| Envelope | ClientHello has neither fence nor operation ID. All other messages have a complete fence. Command, CommandAccepted and CommandResult require an operation ID; every optional ID that is present is also a non-nil 16-byte UUID. |
| CommandAccepted | Accepted or Running only. This is acceptance/progress, not execution completion. |
| OperationStatus | Accepted/Running/Completed have no Failure. Failed requires a valid Failure other than Cancelled or OutcomeIndeterminate. Cancelled requires Failure(Cancelled); Indeterminate requires Failure(OutcomeIndeterminate, Never). |
| CommandResult | Final operation states only. Completed carries a non-Failure result; other final states carry the corresponding Failure. A successful query may return a Running terminal, Active/Failed/Expired transfer or Failed search snapshot. `acknowledged` is a void completion, not CommandAccepted. Optional field 2 `handler_duration_us` is an advisory native monotonic measurement, not an authorization or completion proof. Older peers may omit or ignore it. |
| TerminalSession | Running has no exit code and cannot claim complete output; Exited has an observed code; Terminated may have one. Optional input sequence and output completion remain unknown when omitted by older peers. |
| TerminalEvent | Outer/nested terminal IDs agree. Exited carries Exited or Terminated only. Retained Output remains readable after process exit. |
| TransferStatus | Acknowledged offset does not exceed declared size. Completed has equal offset/size and a 32-byte digest. `resumable` is current eligibility and can be true only while Active; it is never evidence of a verified matching-content checkpoint. |
| TransferEvent | Active/Completed/Cancelled have no Failure. Failed requires a valid Failure excluding Cancelled/OutcomeIndeterminate. Expired requires DeadlineExceeded. Unknown publication outcome belongs to the operation's Indeterminate state. |
| Failure details | CursorGap requires its matching detail and `requested < retained_base <= end`. A future cursor is application InvalidArgument, not a retention gap. LimitExceeded belongs only to ResourceExhausted, with a nonempty NUL-free label of at most 128 bytes and positive maximum. Generic ResourceExhausted may omit detail; all other codes have no typed detail. These checks apply recursively in results, resume and events. |
| Snapshot collections | Every resource ID is valid and unique within its own typed collection: ResumeRequest/Response and TerminalList/SearchList/ProxyList. Unrelated typed namespaces may reuse the same UUID bytes. |
| SearchResults | Required status; nonempty bounded NUL-free match paths; optional line numbers are 1-based. `result_count` is cumulative found matches at the snapshot; `next_offset` is the exclusive absolute position after this page. `matches.len <= next_offset <= result_count`, and `truncated` iff `next_offset < result_count`. Empty current Running pages and empty end polling are valid. |
| DirectoryList | Entries are valid FileInfo; a bounded nonempty continuation token is present iff truncated. |
| File data | Only regular-file FileInfo may carry line_count. FileContents.line_offset is the actual returned 0-based start within total_lines, not a negative tail request echoed back. Binary metadata may use offset=0,total_lines=0. WriteFile.utf8_content must be valid UTF-8, including empty text; arbitrary binary uses transfer chunks. |
| ProxyEvent | Head/body/complete/failure are exclusive oneof alternatives; upstream HTTP error statuses remain ordinary Head statuses. Ordering, actual loopback routing, redirects, startup flag and aggregate body limits require stateful adapters. |

SearchResults.truncated and DirectoryList.truncated describe **continuation of
the captured page**. They do not report incomplete source scanning caused by
max_results, timeout or retention. Compatibility adapters must preserve/report
those reasons separately when actual reference behavior is captured; they must
not silently map a legacy incomplete-search warning into this pagination flag.
These private wire decisions do not assert hosted MCP schema/result parity.
