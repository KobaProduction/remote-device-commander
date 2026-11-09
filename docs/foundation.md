# Implemented clean-architecture foundation

This page describes **implemented code**, not the complete [target architecture](architecture.md). The current production entry points remain nonfunctional bootstraps, and none of these domain transitions proves remote access, successful authentication or file integrity.

## Crate ownership

| Crate | Implemented responsibility | Outbound dependencies |
| --- | --- | --- |
| `rdc-client-domain` | Device enrollment identity, connection capabilities, terminal sessions scoped to device + boot, transfer progress, typed UUIDs | `uuid` |
| `rdc-client-application` | Asynchronous interfaces for terminal, file and state adapters; session and transfer state coordination with optimistic concurrency | client domain |
| `rdc-client` | CLI bootstrap; reports version only | none |
| `rdc-server-domain` | Device approval/revocation and grouping, validated labels, issuer-scoped subject grants, operation acceptance/outcomes, transfer progress, typed UUIDs | `uuid` |
| `rdc-server-application` | Async device/grant/operation repository contracts, administrative authorization, audit, directory vs. provisioning ports, approval/revocation and queueing use cases | server domain |
| `rdc-server` | CLI bootstrap; reports version only | none |

Dependency direction is inward: runtime and later adapters -> application -> domain. No MCP/HTTP/gRPC/Protobuf/ORM/OIDC/OS SDK is imported by domain or application. Shared wire contracts and concrete adapter crates intentionally do not exist yet.

## Invariants already represented

- Device approval/revocation is one-way; group membership is modeled separately and does not implicitly grant access; verified device credential enrollment, operator authentication and revocation propagation are future adapters and integration behavior.
- A caller is identified by both external issuer and subject; device grants are explicit and scoped to exact capabilities. Administrative permission is separate from terminal/file grants.
- Enqueueing an operation checks grant and approved capability before using an **atomic** insert-if-absent port. Operation IDs carry a boundary-computed request digest. Transport acceptance is distinct from execution result; uncertain outcomes are not assumed successful or automatically repeated.
- Device status changes and corresponding audit events must be persisted in one transaction using a compare-and-swap guard. Port tests model the transaction semantics; no database implementation exists.
- Terminal sessions use explicit device, boot and session UUIDs, never raw PID identity; cursors and file acknowledgements detect gaps and overlaps and allow complete duplicate acknowledgements.
- File paths, byte transfer, permissions, cryptographic proof, content integrity, retention, OS process control and actual backpressure remain adapter/vertical-slice work. The domain progress counters are not file integrity verification.

Application ports return sendable asynchronous futures and are object-safe for later adapter composition. The test-only in-memory adapters are not shipped as runtime services.

## Development sequence

1. Freeze the first authenticated device handshake and versioned Protobuf envelope with compatibility fixtures; implement *both* gRPC and binary WSS adapters using the same application operation semantics.
2. Add the first transactional server persistence adapter (SQLite with versioned migrations), scoped OIDC verification, enrollment proof and operator authorization. Exercise negative cases with actual persistence and authenticators.
3. Add Windows/Linux terminal and file adapters, secure device credentials, bounded resumable transfer and reconnect reconciliation. Wire the runtime composition roots without sending unauthorized commands.
4. Add mandatory tracing, metrics and log export with correlation/redaction, then verify the full first-slice acceptance matrix in [development](development.md).

Keep any claim about compatibility, supported embedded target or security enforcement conditional on runtime contract and hardware tests.
