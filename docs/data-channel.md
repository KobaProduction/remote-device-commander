# On-demand auxiliary WSS channel — lifecycle and streaming contract

**Status: partial implemented transport with isolated acceptance, not a deployed production data plane.** Signed-key-authenticated auxiliary WSS, Protobuf framing, bounded file/HTTP multiplexing, late file admission, per-stream cancellation and lifecycle timeouts have executable Rust tests. Full cross-device, externally authenticated HTTP/MCP gateway and release/security interoperability acceptance remain open. This document owns two-WebSocket lifecycle, sharing, timeout and stream-isolation requirements. [Device protocol](protocol.md) owns the versioned wire and fencing; [HTTP proxy](http-proxy.md) owns loopback/HTTP policy; [security](security.md) owns credentials and caller authorization; [development](development.md) owns acceptance. Source and tests, not this status paragraph, define current implemented behavior.

## Decision and scope

An RDC Client makes **all connections outbound** to RDC Server. The baseline lightweight client uses two possible WSS connections, both authenticated by a fresh P-256 device-key signature after Coolify HTTPS termination:

1. **Control WSS (always while connected):** enrollment-independent normal device handshake, current route lease/heartbeats, terminal commands and output, file/proxy session admission, cancellation and status, auxiliary-channel demand and fencing. It must remain responsive when the data plane is congested.
2. **Auxiliary WSS (lazy, zero when idle):** binary upload/download chunks, HTTP request/response bodies, headers, SSE and local MCP Streamable HTTP traffic. One physical auxiliary socket multiplexes many unrelated transfers, proxy sessions, ports and HTTP streams by typed IDs. It is not a separate SSH, MCP protocol, terminal or user session.

**gRPC is deferred as an optional legacy/compatibility adapter**, not the baseline transport for the new file/proxy functionality. Do not delete its existing implementation or silently claim feature parity. Both channels share Prost framing and the P-256 proof-of-possession contract; the client does not embed an MCP server, HTTP listener, database or UI.

No auxiliary connection is opened merely because the client starts, a device is online, an HTTP proxy capability is advertised, or a proxy route has been registered. It is opened only when an **authorized live file operation or HTTP request/stream** actually needs data movement. Terminal-only activity must never open it. A stream is not allowed to fall back to control WSS when the auxiliary channel fails.

```mermaid
flowchart LR
  A["AI / MCP / HTTP caller"] -->|"authenticated API"| S["RDC Server"]
  C["RDC Client (Rust)"] -->|"outbound WSS control + signed device proof"| S
  C -->|"lazy outbound WSS data + signed device proof"| S
  C -->|"approved file root"| F["Local files"]
  C -.->|"startup-opt-in, literal loopback"| H["Local HTTP / MCP"]
```

## Identity, admission and binding

The auxiliary socket has its own `data_channel_uuid` and transport lifetime, but **never creates a second device identity or independently authoritative route**. The currently authenticated control channel owns a route fence: `(device_uuid, boot_uuid, connection_uuid, server_epoch_uuid, generation)`. Each WebSocket receives an independent server-generated random challenge. The client signs a context- and purpose-separated message using its approved P-256 key; the server verifies the signature against the enrolled SPKI fingerprint and current non-revoked registry state. The client verifies Coolify's HTTPS certificate on both connections. No separate client/server RDC TLS certificate is used by WSS.

The server sends a typed `DataChannelDemand` on **control WSS** only after verifying current caller device access, device capability, resource budget and an actual pending data consumer. The demand carries a one-use unpredictable nonce and short bounded expiry (candidate 15 seconds). The client alone initiates auxiliary WSS. Its first frame is a typed `DataChannelHello` binding the exact current control fence, nonce, fresh channel UUID, version and offered data limits. After verifying the data-socket key proof, one-use nonce, expiry, full fence, negotiated capabilities and current registry/revocation state, the server returns `DataChannelWelcome`. Until this acknowledgement **no file/proxy data is accepted**.

The nonce is consumed exactly once; a replay, wrong key/device/boot, expired generation, unapproved capability or late packet is rejected and must not replace a newer auxiliary channel. Each file/proxy consumer retains its own verified principal and device grant; revoking **one caller's** access cancels only that caller's streams, while device-registration or control-route revocation invalidates the entire auxiliary channel. An auxiliary channel established before a control reconnect is invalid even when its device UUID remains the same. On control disconnect/revocation/boot change, close or quarantine the auxiliary socket immediately, fail its active streams explicitly, and require new demand/handshake after fresh control authentication. This must not terminate unrelated OS terminal processes merely because the data plane failed.

The auxiliary WSS uses a distinct server upgrade route or WebSocket subprotocol from control, with the same trusted TLS ingress policy. The concrete path and negotiated subprotocol are versioned deployment/schema decisions, not arbitrary remote URLs injected into control messages. The client connects only to its configured RDC Server authority.

Only one auxiliary WSS is active per current device control lease for the MVP. Multiple simultaneous file/proxy demands **coalesce** into a single opening attempt. Demand messages do not enable the device-local proxy capability: only a binary built with HTTP support **and launched with the operator's local `--enable-http-proxy` flag** may service proxy requests. Control messages may request *wake, drain, status and close of the auxiliary transport*, but cannot remotely override that local proxy opt-in.

## Runtime states and ownership

`Dormant -> Requested -> Connecting -> Active -> Draining -> Dormant`; any intermediate state can transition to `Failed/Backoff`, then `Dormant` or a new `Requested` if demand still exists. A generation counter/nonce fences late open completions. Only the client dials; the server never dials inbound to the device.

- **Dormant:** no WSS; proxy route registrations and completed-transfer metadata may still exist independently.
- **Requested:** server admitted a real file/HTTP consumer and issued one demand on control; new consumers join that demand.
- **Connecting:** one client-side dial/handshake is in flight with a bounded deadline. On timeout reject all waiting consumers with a typed `DEADLINE_EXCEEDED` or `DEVICE_UNAVAILABLE`, without blocking control.
- **Active:** admitted file and HTTP streams use bounded per-stream queues and credit-based flow control; owner state tracks distinct pending/in-flight consumers and last useful progress.
- **Draining:** no new frames for a completed stream; release its ownership atomically, allow already accepted close/ack frames to flush within a small configurable grace. New demand before close returns to `Active`; an obsolete delayed timer cannot close the replacement channel. A normal control-plane close request **must not** evict a different caller's active file/proxy work; it may only close an idle channel. Explicit cancellation of active owners precedes any forced teardown and is audited.
- **Failed/Backoff:** fail or classify in-flight work; exponential retry with jitter is allowed only for still-live *safe* demand, not indeterminate writes or HTTP POSTs. No permanent idle retry task.

An auxiliary socket is kept while **any** active file consumer, active HTTP request/SSE stream, pending attachment/handshake, or recently used proxy lease needs it. Use an explicit active-consumer set or leases, not a single mutable "busy" boolean; releasing one transfer must not release another. A registered but **dormant** proxy route may survive auxiliary socket closure and wake it again on the next authorized HTTP request. Such a logical route does not imply that the target HTTP process is running; reachability is checked only when a real request arrives. A `proxy_session_uuid` is never an authority token and does not by itself require an open WSS indefinitely.

Channel close is allowed only after checking the current control generation and all leases **again under one serialized state transition**. Connection status/telemetry is advisory; absence of a telemetry event is not proof of no consumers.

## Timers and progress

The values are **initial configurable defaults requiring real device measurements**, not compiled constants or claims of existing behavior. Enforce local/server negotiated ceilings and use monotonic clocks. A control heartbeat or WebSocket ping/pong only proves transport liveness and **never resets work-idle timers**.

| Clock | Proposed default | Reset by | Expiry action |
| --- | --- | --- | --- |
| Auxiliary dial/handshake | 15 s | Never; one attempt | Fail pending consumers, close incomplete socket, bounded retry only for still-live safe demand |
| Active file progress | **10 s** | Actual newly acknowledged file bytes/offset or an explicitly confirmed transfer completion | Expire/cancel the affected transfer, stop its I/O, release its channel lease; clean temporary data under bounded retention |
| Proxy warm-idle | **5 min (300 s)** | Actual authorized HTTP request/response headers or body activity on the route | After no live request/SSE remains, release proxy warm lease; close auxiliary WSS if no other consumer |
| HTTP/SSE stream liveness | 5 min candidate | Downstream/upstream meaningful traffic, including a protocol heartbeat that reaches its intended consumer | Cancel a silent orphaned stream; never interpret an HTTP listener sitting idle without a request as activity |
| Channel close grace | 2 s candidate | New demand cancels drain | Flush bounded acknowledgements; close only after rechecking leases |
| Control heartbeat/failure | Existing negotiated control contract | Valid control-channel traffic | Independently invalidate auxiliary lease on lost/revoked control |

### Runtime configuration (implemented in the server composition)

The server reads the following optional environment variables **at startup**. Values are positive integer **seconds**; malformed/zero/out-of-range values abort startup rather than silently reverting to a constant. Allowed range: attachment/close grace 1–60 s; file stall, proxy warm idle and HTTP/SSE inactivity 1–3600 s.

| Environment variable | Default | Enforced in |
| --- | ---: | --- |
| `RDC_DATA_ATTACH_TIMEOUT_SECS` | 15 | One-use data WSS handshake admission |
| `RDC_FILE_STALL_TIMEOUT_SECS` | 10 | Per-transfer ACK progress, bounded file receive |
| `RDC_PROXY_IDLE_TIMEOUT_SECS` | 300 | Auxiliary WSS warm retention after HTTP activity |
| `RDC_HTTP_STREAM_TIMEOUT_SECS` | 300 | Independent silent HTTP/SSE stream and body read |
| `RDC_DATA_CLOSE_GRACE_SECS` | 2 | Final ACK drain before sleeping a file-only WSS |

For example, `RDC_FILE_STALL_TIMEOUT_SECS=30 RDC_PROXY_IDLE_TIMEOUT_SECS=120 rdc-server serve ...` sets a 30-second file progress budget and a two-minute proxy warm idle. The server is the single authority for these channel lifetimes: it encodes its validated values as milliseconds in the authenticated control `DataChannelDemand`; the Rust client validates and uses them for its own data-WSS I/O. Do not give two separately configured processes conflicting copy-pasted timeout constants. Changing environment variables requires restarting RDC Server; active transfers are not re-timed in place. Transport handshake/identity checks and individual OS request connect deadlines are distinct from these *work-idle* timers.

For files, **10 seconds of no actual progress applies per transfer**, not per physical WebSocket: another stream's traffic cannot keep a stalled transfer alive. Download bytes delivered into a bounded queue count as progress only while downstream consumption/credit continues; filling a buffer while the MCP/HTTP caller has abandoned the result does not. An explicit paused-transfer feature, if added later, needs its own bounded expiry and a verified checkpoint; it must not silently disable the 10-second rule. Failed reads/download source changes are explicit errors; uploads are published only after size and SHA-256 verification. Unknown upload publication outcome must be reported as indeterminate and never automatically replayed.

For proxy, **five minutes of inactivity may close the auxiliary socket even if a route is still registered**. The route becomes dormant; an authenticated subsequent request wakes it. Open HTTP/SSE requests count as live consumers only while their caller and stream are alive and their own liveness bound has not expired. A long-lived SSE stream must use real response traffic/keepalive within that bound; otherwise it is cancelled, not allowed to pin the socket forever. Server HTTP readers use an independent monotonic event-wait deadline; periodic grant revalidation (three-second interval) does not extend it. The streaming head and body use the same permission-check path, comparing the active grant's persisted incarnation with the one captured at admission. A replacement grant cannot revive that old stream. File transfer admission/progress/completion uses the same incarnation boundary. Detected denial cancels only the scoped transfer or stream; bytes already delivered and OS effects cannot be undone. Checks are not atomic with device dispatch. Do not poll or proactively call local loopback services just to keep the channel warm.

The failure of a local application/port does not require tearing down the device channel. Return a bounded HTTP gateway error (such as 502 for connection failure, 504 for timeout), close only that HTTP stream, and retain/rearm the proxy route according to the same warm-idle policy. A later request may succeed if the service restarts. Do not retry unsafe methods automatically.

## Typed multiplexing wire design

The single authoritative Protobuf schema includes the following additive message families. Its initial control/data WSS adapters now route file, HTTP, admission and cancellation frames in isolated tests; protocol versions and compatibility still require independent security review before production rollout. Previous v1 tags remain intact:

- Control `DataChannelDemand`, `DataChannelState`, `DataChannelClose` (demand, attach status, graceful drain/error, channel/fence identity).
- Auxiliary `DataChannelHello/Welcome` and `DataFrame` containing full bound channel identity, a typed `stream_uuid` and oneof `TransferChunk`, `TransferAck`, `ProxyRequestHead`, `ProxyResponseHead`, `ProxyBodyChunk`, `WindowUpdate`, `StreamEnd`, `StreamCancel` or typed `Failure`.
- Every data stream identifies exactly one **existing** transfer UUID or proxy session UUID, plus its own stream UUID and origin/direction. Reject unknown, mismatched or closed owners. Existing terminal-session UUIDs are never used to address file or proxy streams.
- Keep admission, transfer status, proxy route lifecycle and terminal command/results on control. Transfer payload bytes and HTTP/SSE payloads use auxiliary only. Distinct operations and transfers retain their existing replay/final-result semantics.
- Ordered byte offsets, independent per-stream send/receive credit, bounded channel-wide credit, explicit half-close/end, cancellation, terminal errors and race-safe deduplication. WebSocket frame order **does not substitute** for logical offsets, per-stream state or backpressure.
- Send Protobuf `bytes` as binary WSS frames. No Base64 on the device network. Base64 is a presentation fallback only where an MCP JSON tool requires it. Do not buffer entire files or unbounded SSE responses in RAM.
- A channel-level fair scheduler sends bounded chunks among active streams so a large file cannot indefinitely starve an HTTP request on the auxiliary link. The separate control TCP/TLS socket isolates command latency from auxiliary congestion; it does not remove TCP head-of-line blocking *inside* the auxiliary socket.

The existing `Envelope`, `Command`, `TransferStatus`, `ProxyEvent` and resource IDs remain the semantic foundation. Their exact placement and transition to the new auxiliary frame family require a schema diff/compatibility review before writing the .proto. No silent acceptance of old peers that advertise files/proxy but cannot bind the auxiliary channel; respond with negotiated `CAPABILITY_DISABLED` or an explicit unsupported-version failure.

## Candidate additive Protobuf allocation — review required

The following allocation exists in the working-tree Protobuf schema and has both structural validation and isolated WSS adapter tests; it has **not received independent production security review or deployment acceptance**. Do not infer permission for an incompatible protocol rollout. The original `Envelope` uses payload tags 10–21; existing tags, reserved ranges and v1 message definitions must remain unchanged.

| Proposed location | Tag(s) | Meaning |
| --- | --- | --- |
| `Envelope.payload` (control) | 22 | `DataChannelDemand`: channel UUID, unpredictable 32-byte nonce, expiry, offered bounded data capacities |
| `Envelope.payload` (control) | 23 | `DataChannelState`: requested/connecting/attached/closed status keyed to the exact channel UUID and route |
| `Envelope.payload` (control) | 24 | `DataChannelClose`: scoped drain/close intent; never unconditional destruction of another caller's work |
| New `DataEnvelope` (auxiliary) | 1–4 | Protocol version, channel UUID, **full control route fence**, unique message UUID |
| `DataEnvelope.payload` | 10–11 | `DataChannelHello` containing the one-use nonce; `DataChannelWelcome` with downward-negotiated chunk/stream limits |
| `DataEnvelope.payload` | 20–21 | Existing `TransferChunk` (binary content), new compact monotonic transfer acknowledgment |
| `DataEnvelope.payload` | 30–32 | Existing `RequestProxy`, `WriteProxyBody`, `ProxyEvent` for HTTP/SSE headers and body |
| `DataEnvelope.payload` | 40–42 | Owner-scoped positive stream credit, explicit half-close/end and cancellation |

The actual schema must preserve an unambiguous **typed owner** (`transfer_uuid` versus `proxy_session_uuid + stream_uuid`) in every data, credit, close and cancel message. Never use a UUID supplied by a remote caller as implicit authorization. Prohibit a data-frame payload in the initial socket handshake; accept only `Hello` first and no content before authenticated `Welcome`. Validate the nonce length, expiry and single-use consumption, **full** current route match, TLS peer identity, per-message size, bounded owner count, strictly increasing acknowledgments, byte offsets and credit **before allocation or OS effects**. Enforce an aggregate request-body budget separately from the per-frame limit.

The server WSS ingress should use a distinct path (candidate `/device/v1/data`) on the server's loopback WSS listener behind Coolify TLS; this path is **not** an external MCP HTTP endpoint. The client computes the endpoint only from its already validated configured RDC Server origin. An old client/feature-off device must continue to use the current control protocol without attempting the auxiliary handshake. A version/minor and feature-negotiation decision, expiry/replay/signed-proof negative integration fixtures, and independent protocol/security review are required **before advertising or using** these tags on a live WSS connection.

## File download/upload caller UX

An authenticated MCP tool call is **an initiator**, not a worker that must babysit every device-side chunk. A request starts or resumes an explicit `transfer_uuid`; RDC Server coordinates the binary chunk loop and acknowledgements over auxiliary WSS while the caller consumes a **bounded** result stream or authenticated download artifact. An upload similarly streams from the caller/approved server artifact into the client's temporary file and publishes only after integrity checks.

Preferred surface: typed `begin_download`/`begin_upload`, `get_transfer`, `cancel_transfer` with server-managed byte pumping; short files may be returned as inline text/Base64 when consumer limits permit. A large file may use an authenticated, device-scoped HTTP binary stream or a server-owned bounded spool with separately authorized retrieval. A spool must have a per-device/caller quota, short retention, protected filesystem permissions and assured cleanup; it never becomes an unbounded persistent shared file store. **Do not assume ChatGPT or every MCP host automatically supports binary attachments or follows resource URLs**. For hosts restricted to JSON tools, explicit bounded `read_transfer_chunk`/Base64 is the compatibility fallback, not the required internal transfer engine. No global public presigned link is granted by possession of a transfer UUID.

Explicit consumer cancellation, disconnect, stalled downstream credit or transfer timeout cancels the corresponding device transfer and frees its lease. Two different caller sessions are independently authorized on every use of a handle. A caller can request terminal operations while transfer bytes flow: the independent control channel remains responsive. A transfer completing or expiring must **not terminate a terminal session**.

## HTTP/MCP reverse proxy behavior

A proxy *registration* selects `(device_uuid, literal_loopback_address, port, base_path)` and receives `proxy_session_uuid`; it is not an immediate TCP dial and not a reason to keep auxiliary WSS alive forever. The first valid request over an authorized route causes on-demand data-channel creation. Several ports and MCP Streamable HTTP endpoints share the same auxiliary WSS using separate proxy sessions and stream UUIDs.

Preserve method, origin-form path/query, status, safe headers, request/response body, chunk order, SSE and cancellation. The implemented public Gateway selects `RequestProxy.stream_response=true`; device responses require an initial bounded `DataStreamCredit` sent after the HTTP head, and subsequent body credits are restored when the external consumer drains each chunk. Legacy-less bounded `proxy_request` JSON mode still aggregates at most 1 MiB. No single slow HTTP reader may exhaust the shared data socket: a full bounded per-stream queue cancels that HTTP stream without disconnecting other file/proxy work. Restrict destination to local `127.0.0.1` or `::1`, disallow DNS, remote hosts, scheme/authority injection and redirects outside the same approved origin. Never inject RDC bearer tokens into local HTTP/MCP calls. A recorded proxy route must not bypass per-request caller/device authorization or the client startup proxy flag.

The external MCP transport and its session/revision rules belong to the MCP consumer: **do not confuse an MCP session, `ProxySession`, HTTP stream or auxiliary WSS lifetime**. An MCP initialization/POST may open a short-lived HTTP stream; an SSE GET may keep a long-lived stream active. When both close, the auxiliary socket becomes eligible for warm-idle shutdown without invalidating a legitimate persisted gateway URL or the control channel.

## Loss, recovery and safety matrix

| Situation | Mandatory outcome |
| --- | --- |
| Terminal only; no file/proxy demand | Control WSS only; auxiliary absent |
| First download while auxiliary dormant | One authorized demand on control; client outbound auxiliary dial; bounded attach; file chunks flow on auxiliary |
| Two file transfers start concurrently | One shared auxiliary socket; independent UUIDs, byte windows, timeouts and cancellation |
| Transfer finishes while proxy stream active | File lease released; auxiliary remains for proxy |
| Transfer stalls 10 seconds without progress | That transfer expires; auxiliary closes only if no other demand/lease survives |
| Proxy registered but receives no HTTP | No perpetual WSS; after 5 min warm-idle close and later wake on request |
| Multiple loopback ports and MCP/SSE | Independent proxy/stream IDs, bounded fair multiplexing; one auxiliary connection |
| Local HTTP server crashes or refuses connection | HTTP 502/504 to affected request; no device/control disconnect; later request may wake/retry a new *call* |
| Proxy SSE caller disconnects or stops consuming | Cancel and reclaim only that stream; route remains or dormants under warm policy |
| Control WSS disconnects/revoked or new epoch starts | All old auxiliary frames rejected; close channel and invalidate old leases; reauthentication required |
| Auxiliary WSS drops with control still live | Terminal unaffected; active streams fail or safely reconcile by typed checkpoint, never blindly replay a mutation |
| Old auxiliary dial completes after newer generation | Reject as stale; no replacement of current connection |
| A file/HTTP request is cancelled during auxiliary dial | Remove its pending lease; if no other consumer remains, cancel opening and return to Dormant |
| New data request races with a planned idle close | Atomically cancel drain and reuse the current healthy channel or open exactly one replacement |
| Operator requests idle auxiliary close while another agent transfers | Report busy/close-deferred; do not drop another authorized caller's stream |
| Caller with no device grant guesses proxy/transfer ID | Deny without leaking resource content/visibility |
| One caller's access is revoked during multiplexed streams | Cancel only that caller's streams and temporary access; other authorized streams may continue |
| Device enrollment/key is revoked while both WSS links are active | Invalidate control and all auxiliary streams within the accepted revocation bound; deny new attachments immediately |
| Proxy runtime flag off, even if server requests wake | No loopback HTTP I/O; capability disabled; file demand unaffected |
| HTTP POST response lost after request may have executed | Outcome indeterminate; never automatically POST again |
| Upload partial/digest mismatch/path escapes root | No final-file publication; bounded cleanup/verified resume only |

## Resource and embedded constraints

Use the shared signed-key challenge contract and Protobuf wire types; compile the lightweight client with WSS only, with HTTP proxy as optional **compile-time** support and explicit **runtime** opt-in. Neither gRPC/Tonic nor the server-side MCP SDK, database, browser or HTTP listener belongs in the embedded client baseline. Preserve an optional gRPC compatibility feature only while justified by tests and consumers.

All allocation and scheduling is bounded before accepting a stream: concurrent transfers/proxy streams and ports, total queued bytes, per-stream window, chunk size, open file descriptors, TLS buffers and queued handshake attempts. The existing Protobuf envelope hard cap is 1 MiB and chunk cap 256 KiB; an initial 64 KiB default data chunk can be negotiated downward for weaker targets. Four transfer/proxy resources per device is the current schema ceiling, **not evidence of embedded RAM suitability**. Reject above-budget work instead of growing queues or sacrificing control responsiveness.

Measure idle control-only RSS, active auxiliary RSS, two-socket TLS overhead, bytes per active stream, binary size by Cargo feature, fairness/control p99 latency under throttled file transfer, CPU and reconnect storms on actual Linux/x86_64 and representative ARM/embedded targets. Do not advertise OpenIPC/router support from a cross-compile alone.

## Verification contract and rollout boundary

Before implementation, the protocol owner and security reviewer must accept the concrete new .proto message tags, version negotiation, channel nonce lifecycle, same enrolled-key application authentication, timing policy and recovery errors. Keep existing gRPC code intact until explicitly retired; the two-WSS implementation is the selected primary path. Implementation follows focused red/green tests and only then full integrated acceptance:

1. Deterministic state-machine tests: concurrent wake coalescing; zero-demand dormancy; timers using a fake monotonic clock; idle proxy wake; shared leases; drain-vs-new-demand races; stale delayed callbacks; 10-second transfer expiration; five-minute proxy warm expiry.
2. Real WSS signed proof on both connections: correct device/boot/route/nonce succeeds; wrong key/replay/expired nonce/revocation/new generation fails closed; no data before welcome; bounded attach failure leaves control functioning.
3. Binary upload/download roundtrip with digest and atomic publication; corrupt/out-of-order/duplicate bytes, root traversal, source mutation, dropped consumer, interrupted spool and bounded checkpoint reconciliation.
4. Real local HTTP POST/GET and SSE from multiple ports, including MCP `initialize`, `tools/list`, `tools/call`; cancellation, headers, redirects, upstream crash, blocked upstream, denied callers and proxy disabled at startup.
5. Concurrency/transport stress: terminal responsiveness during a throttled multi-stream file transfer; data-only loss does not kill terminals; control loss invalidates auxiliary; high-frequency wake/sleep never leaks tasks, FDs or buffers.
6. CLI/release: WSS-only build on Linux plus selected embedded targets, measured static size and idle/peak RSS; optional gRPC feature does not enter the lean build graph.

**This is not proof that any two-channel behaviors exist in the current runtime.** Implement and test the new behavior before changing default capabilities or publishing a production support claim.
