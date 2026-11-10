# Device protocol and MCP contract

Design contract; no network implementation or final Protobuf schema is shipped yet. Field numbers, exact limits, and authentication handshake encoding must be frozen with the first interoperable implementation.

See the [conceptual model](system-model.md) for device/client/server entities, application use cases and common error semantics. This document remains the owner of concrete transport and wire decisions. The [MCP 2026-07-28 specification](https://modelcontextprotocol.io/specification/2026-07-28) introduced stateless requests without protocol-level MCP sessions; **terminal sessions remain explicit RDC resources**. The current project has not selected and validated the exact MCP revision(s) of its real consumers or Rust SDK, so compatibility and any legacy adapter must be decided before implementation. Do not mistake the private gRPC/WSS connection lifecycle for MCP protocol sessions.

## JSON and Protobuf boundaries

MCP uses JSON-RPC and JSON Schema through the official Rust MCP SDK. Derive JSON serialization/deserialization and tool schemas from typed Rust boundary DTOs using Serde and Schemars. Validate constraints before invoking application ports; schema generation alone is not runtime validation.

Device connections use Protobuf through Prost over both gRPC and binary WSS. One versioned `.proto` source generates the message types used by client and server. Do not maintain separate handwritten device wire structs or an additional JSON device protocol. Generated types stay at adapters and map into domain/application models; no Protobuf dependency in the domain.

The JSON MCP schema and binary device schema serve different boundaries. They share application operations and explicit typed mappings, rather than forcing one transport model through the whole system. Protobuf decoding verifies encoding, not business constraints: validate message sizes, UUIDs, enum values, negotiated capabilities, offsets, paths, and permissions before execution. Preserve unknown-field compatibility instead of treating additive fields as invalid automatically. See [contract tooling](stack.md#typed-contracts-and-validation).

## Two transports, one application

| Adapter | Framing | Shared semantics |
| --- | --- | --- |
| gRPC | One bidirectional `Connect(stream Envelope) returns (stream Envelope)` RPC | Version, identity, commands, results, events, acknowledgement, resume |
| WSS | One binary WebSocket message per serialized Protobuf envelope | The same envelope and application handlers |

TLS is required outside explicit loopback development. Both adapters expose the same send/receive/close port. Connection establishment, transport-specific keepalive, framing, cancellation mapping, and buffering belong in adapters. Application negotiation, command reconciliation, and transfer state belong in common service logic.

The envelope carries a protocol version, message identity, correlation/operation identity where relevant, and a typed `oneof` payload. Payload families cover handshake/capabilities, heartbeat, command acceptance/result/error, terminal input/output/resize/exit, file transfer, acknowledgements, and resume. Do not transport arbitrary JSON command bags.

Negotiate protocol version, supported operations, transfer/message limits, and optional capabilities before accepting commands. Reject incompatible major versions clearly. Preserve Protobuf field numbers, reserve removed fields, and test older peer compatibility as schemas evolve.

## Reliability and limits

The client reconnects with bounded exponential backoff and jitter. Persist identity separately from connection identity. Resume only operations whose local state is known; a new connection does not imply a new terminal or a repeated command.

Scope session identity to device identity and a client boot/incarnation identifier. A recycled PID must never select a different process. MCP compatibility can expose `pid`, while the server maintains an explicit session mapping.

Track operation acceptance and outcome. A delivery acknowledgement is not execution success. Repeated messages with the same operation identity must return the recorded state/result, not blindly rerun shell commands. If a crash occurs between an external side effect and durable recording, report an unknown/indeterminate outcome; do not promise exactly-once shell execution or automatically retry uncertain operations.

Use bounded output queues, chunk limits, concurrent session/transfer limits, deadlines, and flow control. Keep transport liveness independent of long command execution. Output loss/retention expiry must be visible through cursor-gap errors. Disconnect behavior, session lifetime, and cancellation are explicit policy, not accidental adapter behavior.

## MCP terminal surface

The compatibility adapter should preserve familiar Remote Desktop Commander names and parameter behavior where verified:

| Tool | Purpose |
| --- | --- |
| `list_devices` | List only devices visible to the caller, including availability/capabilities |
| `start_process` | Start a command in an allowed shell and return initial output/session handle |
| `interact_with_process` | Write input to a specific session and optionally wait for output |
| `read_process_output` | Read incremental output or an explicit range/tail |
| `list_sessions` | List authorized sessions and their lifecycle state |
| `force_terminate` | Terminate the selected process tree/session and reap resources |

Preserve external `deviceId`, `pid`, shell, timeout, and output offset semantics through explicit translation, not by leaking those names into internal domain identity. Omit `deviceId` only when one eligible device is unambiguous; otherwise return a selection error. Exact schemas require compatibility fixtures against the reference surface before claiming drop-in compatibility. The implementation does not depend on the reference service's infrastructure.

Windows uses an appropriate ConPTY adapter; Linux uses PTY/process-group adapters where available. Minimal environments without PTY support must advertise that limitation. Commands run with the client process's OS privileges; the service does not create a privilege boundary by itself.

## File transfer

The MCP boundary accepts/returns base64 chunks. Decode once into Protobuf `bytes` for device transport; never base64-encode the internal binary stream again.

Each transfer has a UUID, direction, authorized path, declared size, bounded chunk size, offsets, progress acknowledgements, integrity metadata, and expiry. Downloads need a consistent source snapshot or explicit failure when the source changes.

For uploads, write to a temporary file in the destination filesystem. Verify size and SHA-256 before atomic publication. Require explicit overwrite authorization. Resume from acknowledged offsets; repeated identical chunks are idempotent, conflicting chunks fail. Reject path traversal, symlink escapes from configured roots, invalid offsets, excessive sizes, and corrupt chunks. Remove expired/aborted temporary data under a configured retention policy.

Exact file-tool names remain to be finalized; they must remain separate from the binary protocol and use typed request/result schemas.

## Contract verification

Run the same behavioral contract against both transports: handshake/version rejection, authorization, command deduplication, process exit, output ordering/cursors, bounded backpressure, disconnect/resume, revocation, transfer integrity, and cancellation. Test transport-specific failures separately. These tests are acceptance requirements, not tests already present in this bootstrap.
