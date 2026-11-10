# Architecture and ownership

This document records the agreed design. Unless explicitly described in the README as implemented, these are implementation requirements.

## Implementation decision

Build an independent Rust implementation with Remote Desktop Commander-compatible MCP behavior as the reference target. The client, server, protocol implementation, CLI, and OS/integration adapters should use Rust wherever practical. Reuse maintained libraries through application-owned ports instead of implementing every low-level mechanism ourselves. External identity providers remain external; this decision does not introduce a custom authorization server. The [reference register](references.md) records candidate libraries and alternative systems; none has been adopted as the product's upstream or runtime dependency.

Select infrastructure from the current Rust ecosystem, independently of the libraries used by reference applications. The [stack decision](stack.md) selects Tokio/Axum, the official MCP SDK, Tonic/Prost, typed boundary tooling, and SeaORM with SQLite by default and optional PostgreSQL. Selection is documented; these libraries are not yet installed in the bootstrap packages.

The [conceptual entity and interaction model](system-model.md) is a **proposal for owner review**. It describes identities, lifecycles and use-case relationships across client, server and external identity without asserting that corresponding code exists. Until approved, existing documented requirements remain the starting constraints.

## System boundary

```text
AI / MCP consumer ---- MCP over HTTPS ----> Rust server
Briareus ------------ MCP over HTTPS ----> Rust server
HTTP / MCP host ------ HTTPS proxy route ----> Rust server
                                                ^
                                                | outbound device connection
                                                | gRPC or WSS + Protobuf
                                           Rust client
                                                |
                              OS terminal, filesystem, local HTTP services
```

The device client is a connector, not an MCP client or an AI agent. It initiates the connection using an operator-supplied server address. Devices do not require inbound publicly reachable ports. The server routes authorized operations to enrolled devices, including HTTP reverse-proxy streams **only if the client was started with its opt-in proxy switch**. The device does not expose inbound public ports. [Proxy behavior and safety](http-proxy.md) are a separate contract.

The server is one independently deployable service initially. Enrollment, device registry, command routing, and MCP presentation are modules within it; they do not justify separate discovery, identity, or routing microservices. A small operator UI may be added later over the same application ports. A UI is not required in the first bootstrap.

Briareus consumes this product through MCP and authorized management interfaces. It must not maintain a fork of its business logic. The server must remain usable without Briareus.

## Monorepo and dependency direction

Client and server share a Cargo workspace, not an undifferentiated dependency graph. Each must remain independently buildable, packageable, and releasable. Heavy server dependencies must never enter the minimal client through a shared crate.

When implementation begins, each service owns:

| Layer | Responsibility | Allowed dependencies |
| --- | --- | --- |
| `domain` | Entities, value objects, state transitions, capability/access policies | Standard library and narrowly justified domain-only dependencies |
| `application` | Use cases, typed commands/results, ports, orchestration | Its domain and abstract ports |
| `adapters` | OS execution, filesystem, transport, persistence, MCP/OIDC translation | Application/domain and relevant external libraries |
| `runtime` | CLI/config loading, lifecycle, dependency composition | Selected adapters and application |

Use separate crates to enforce meaningful boundaries. Domain and application crates must not import gRPC, WebSocket, MCP, HTTP, ORM, OIDC SDK, or generated Protobuf models. Transport DTOs map to application commands at the boundary. The runtime wires ports to implementations; use cases never instantiate concrete connectors.

These directories are a target ownership map, not a request to create empty crates. Move the bootstrap binary into a runtime crate when adding the first application/domain implementation. Establish the boundary before adding business logic.

## Client contexts

- Device identity: persisted device UUID/key material and enrollment state; metadata is descriptive.
- Terminal: multiple explicit UUID-addressed sessions, process lifecycle, input/output cursors, cancellation, limits, and child reaping; no default terminal session.
- Files: `transfer_uuid` for each authorized upload/download, bounded chunks, resume state, integrity checks, and atomic publication.
- HTTP proxy: **disabled by default**; the device process may enable it explicitly with the proposed `--enable-http-proxy` startup flag. The client advertises its current `http_proxy` capability and serves bounded loopback HTTP/MCP streams over the existing connection by `proxy_session_uuid` only when enabled.
- Connection: negotiated capabilities, heartbeat, reconnect, acknowledgement, and backpressure; process incarnation is `ClientRuntime`, not an AI agent.

OS-specific implementations belong in terminal/filesystem/identity adapters. gRPC and WSS connectors implement one transport port; neither owns execution policy or duplicates the session state machine.

## Server contexts

- Device registry: approval, metadata, capability inventory, online state and revocation; **no DeviceGroup in MVP**.
- Access: authenticated caller, existing per-device access, optional shared `AccessSession` as a resource context (not a new membership or permissions system), and integration trust boundary.
- External identity administration: optional typed directory/provisioning ports, separate from generic login/token verification, with scoped provider adapters and no duplicated credential store.
- Operations: route terminal and file requests; track operation identity and reconciliation only when asynchronous or uncertain execution needs it. No generic Action entity or registry.
- HTTP gateway: follow current device-client `http_proxy` capability; forward only to loopback HTTP/MCP targets. No endpoint registration/approval or extra per-proxy grant in MVP.
- Presentation: MCP schemas/results and optional operator API/UI over the same use cases.

Persistence is an application port with a SeaORM adapter. SQLite is the default server database: a local persistent file, without a separate database service. PostgreSQL is an optional backend for installations requiring greater write concurrency or future scale. Keep repository ports and domain models backend-independent; do not expose SeaORM entities, active models, or connections to use cases. Use versioned migrations tested against both backends. Driver selection and a connection URL select a backend, not an automatic data conversion. Devices have no server database or ORM dependency. A broker is not mandatory. Retention and storage limits are explicit configuration, not unlimited logs/output. See [storage policy](stack.md#storage-and-migrations).

## Shared code

Introduce `shared/protocol/proto` and generated Rust bindings when the first wire contract is implemented. Only versioned wire contracts and narrowly scoped interoperability components belong there. Client/server domain models, global configuration, utility dumping grounds, and provider-specific auth logic do not.

## Data and errors

Use concrete Rust structs, enums, and newtypes. Use UUID-backed identities for devices, sessions, operations, transfers and proxy sessions; keep operating-system PIDs and external compatibility fields separate. Avoid untyped JSON maps in application/domain code. JSON is a boundary format for MCP.

Return stable error codes with structured details and retryability. Presentations may localize messages; clients must not parse English/Russian prose to determine behavior. Logs correlate device, session, operation, and transfer identifiers without recording credentials or file/terminal contents by default.

OpenTelemetry traces, metrics, logs, and bounded context propagation are mandatory infrastructure capabilities. Runtime composition owns providers/exporters and telemetry configuration; domain/application logic remains independent of the SDK. See the [required OpenTelemetry stack](stack.md#opentelemetry-is-required) for bridges, export, redaction, cardinality, and embedded-client constraints.
