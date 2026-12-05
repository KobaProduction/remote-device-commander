# Architecture and ownership

This document records the agreed design. Unless explicitly described in the README as implemented, these are implementation requirements.

## Implementation decision

Build an independent Rust console-first remote-access connector. Remote Desktop Commander is a historical UX reference, not a tool/schema/behavior parity target. The owner-approved [native MCP scope](mcp-compatibility.md) keeps shell-accessible operations in the shell and adds only bounded account-scoped diagnostics alongside terminal, binary transfer and opt-in proxy operations. The client, server, protocol implementation, CLI, and OS/integration adapters should use Rust wherever practical. Reuse maintained libraries through application-owned ports instead of implementing every low-level mechanism ourselves. External identity providers remain external; this decision does not introduce a custom authorization server. The [reference register](references.md) records candidate libraries and alternative systems; none has been adopted as the product's upstream or runtime dependency.

Select infrastructure from the current Rust ecosystem, independently of the libraries used by reference applications. The [stack decision](stack.md) selects Tokio/Axum, the official MCP SDK, Tonic/Prost, typed boundary tooling, and SeaORM with SQLite by default and optional PostgreSQL. Selection is documented; these libraries are not yet installed in the bootstrap packages.

The [conceptual entity and interaction model](system-model.md) is a **proposal for owner review**. It describes identities, lifecycles and use-case relationships across client, server and external identity without asserting that corresponding code exists. Until approved, existing documented requirements remain the starting constraints.

## System boundary

```text
AI / MCP consumer ---- MCP over HTTPS ----> Rust server
Briareus ------------ MCP over HTTPS ----> Rust server
HTTP / MCP host ------ HTTPS proxy route ----> Rust server
                                                ^
                                                | outbound WSS + device P-256 signed proof
                                                | lazy WSS + signed proof (files/HTTP)
                                           Rust client
                                                |
                              OS terminal, filesystem, local HTTP services
```

The device client is a connector, not an MCP client or an AI agent. It initiates an authenticated **persistent control WSS** and, only on file/HTTP demand, an authenticated **auxiliary WSS** using an operator-supplied server address. The same device route and permission policy govern both. [Two-channel lifecycle](data-channel.md) owns the lazy attach, inactivity timers and mixed-stream recovery. Existing gRPC transport is optional compatibility; its new file/proxy parity is deferred. Devices do not require inbound publicly reachable ports. The server routes authorized operations to enrolled devices, including HTTP reverse-proxy streams **only if the client was started with its opt-in proxy switch**. The device does not expose inbound public ports. [Proxy behavior and safety](http-proxy.md) are a separate contract.

The server is one independently deployable service initially. Enrollment, device registry, command routing, and MCP presentation are modules within it; they do not justify separate discovery, identity, or routing microservices. The selected operator UI is a Vue/TypeScript frontend in the same monorepo, using FSD and a typed server HTTP API over the same application ports. Frontend packaging does not introduce another device-control backend. UI implementation is outside the current version-only bootstrap.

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

### Proposed first meaningful package split

The following paths reflect the current service-owned Cargo workspaces and the shared/documentation boundaries. Each service retains separate domain, application and adapter crates under its `src/`; split adapters further only when OS or dependency footprint justifies it.

| Path / package | Contract owner |
| --- | --- |
| `services/server/src/domain` / `rdc-server-domain` | Server-owned registry/access identities and invariants |
| `services/server/src/application` / `rdc-server-application` | Server use cases and typed ports |
| `services/server/src/adapters` / `rdc-server-adapters` | HTTP/MCP/device/identity/persistence/telemetry translation |
| `services/server/Cargo.toml` + `src/` / `rdc-server` | Server binary, settings and composition |
| `services/client/src/domain` / `rdc-client-domain` | Device/runtime and terminal/file/proxy lifecycle invariants |
| `services/client/src/application` / `rdc-client-application` | Device use cases and typed ports |
| `services/client/src/adapters` / `rdc-client-adapters` | Feature-scoped OS, transport, credential-store, loopback HTTP and telemetry adapters |
| `services/client/Cargo.toml` + `src/` / `rdc-client` | Device binary, settings, startup capabilities and composition |
| `shared/protocol` / `rdc-protocol-wire` | Generated wire-only crate from `proto/rdc/device/v1/*.proto` |
| `shared/contracts/http` | Server-generated OpenAPI artifact for frontend generation |
| `docs/reference/mcp` | Versioned evidence/profile data, never a minimal-client dependency |
| `services/frontend` | Vue/FSD frontend with independently owned UI models |

The existing binary/package names and version CLI remain stable through a layer move. Each new crate must contain an exercised contract/invariant or adapter; directory creation alone is not foundation acceptance. Application depends on its own domain. Adapters depend on its application/domain and selected infrastructure. Runtime composes adapters/use cases. Neither service's inner layers depend on the other's inner layers or on generated wire/OpenAPI/ORM models.

Shared wire generation is transport-neutral; optional Tonic bindings must not make WSS-only/minimal clients inherit gRPC server dependencies. Pin protoc/codegen and select build-time generation or checked-in generated output with a reproducibility check before adopting either approach. Build-host dependencies are classified separately from device runtime dependencies. A future `tools/xtask` is justified only by a real exporter/checker/generator command; do not pre-create shared utils, global settings or shared domain/IAM packages.

Each service owns its Cargo workspace and lockfile; one integration owner serializes shared schema/codegen and CI changes. Service owners request those changes directly and agree a frozen revision before dependent edits; concurrent agents must not each rewrite the root build. The current common entry remains `scripts/verify.sh`.

### Executable dependency rules

Apply Clean Architecture independently to both Rust services. With the first layer split, add an architecture check over Cargo metadata: classify each first-party crate by service and layer; reject unknown classifications, reverse dependencies, cycles, cross-service domain/application dependencies and infrastructure dependencies reachable from the inner layers. Domain dependencies use an explicit narrow allowlist; application depends on its domain and approved abstract-port support. Adapters depend inward; runtime composes adapters and use cases. Shared Protobuf/generated HTTP/ORM models stay outside the inner layers. Minimal-client dependency checks must include feature-enabled and transitive server-library leakage, not only direct dependency names.

The checker must examine normal/build and feature-specific edges, with separately justified test dependencies. Use forbidden-edge fixtures to prove it rejects violations, and integrate it into the common hook/CI gate before substantive domain/application code. Rust crate boundaries enforce declared dependencies; Clippy complexity checks alone do not validate Clean Architecture. No dependency-graph checker or split service crates exist in the current bootstrap.

Frontend dependency direction and enforcement are owned by [the frontend contract](frontend.md); the public server/frontend schema boundary is owned by [the HTTP API contract](http-api.md).

## Client contexts

- Device identity: persisted device UUID/key material and enrollment state; metadata is descriptive.
- Terminal: multiple explicit UUID-addressed sessions, process lifecycle, input/output cursors, cancellation, limits, and child reaping; no default terminal session.
- Files: `transfer_uuid` for each authorized upload/download, bounded chunks, resume state, integrity checks, and atomic publication.
- HTTP proxy: **disabled by default**; the device process may enable it explicitly with the proposed `--enable-http-proxy` startup flag. The client advertises its current `http_proxy` capability over control WSS and serves bounded loopback HTTP/MCP streams over the **on-demand auxiliary WSS** by `proxy_session_uuid` only when enabled. An idle registered route does not pin the data connection.
- Connection: authenticated persistent WSS control with negotiated capabilities/heartbeats/fencing, plus one outbound auxiliary data WSS admitted on actual file/proxy demand. Separate buffering/backpressure and lease-driven wake/sleep protect terminal latency; process incarnation is `ClientRuntime`, not an AI agent.

OS-specific implementations belong in terminal/filesystem/identity adapters. WSS control and data adapters share typed application use cases without duplicating session policy; the optional gRPC compatibility adapter must not introduce Tonic into a WSS-only client. Channel state is not a file, terminal or proxy aggregate.

## Server contexts

- Device registry: approval, metadata, capability inventory, online state and revocation; **no DeviceGroup in MVP**.
- Access: authenticated caller, existing per-device access, optional shared `AccessSession` as a resource context (not a new membership or permissions system), and integration trust boundary.
- External identity administration: optional typed directory/provisioning ports, separate from generic login/token verification, with scoped provider adapters and no duplicated credential store.
- Operations: route terminal and file requests; track operation identity and reconciliation only when asynchronous or uncertain execution needs it. No generic Action entity or registry. Diagnostics summarize existing bounded account-owned operation history through its typed persistence port; no extra device command or database.
- HTTP gateway: follow current device-client `http_proxy` capability; forward only to loopback HTTP/MCP targets. No endpoint registration/approval or extra per-proxy grant in MVP.
- Presentation: MCP schemas/results and optional operator API/UI over the same use cases.

Persistence is an application port with a SeaORM adapter. SQLite is the default server database: a local persistent file, without a separate database service. PostgreSQL is an optional backend for installations requiring greater write concurrency or future scale. Keep repository ports and domain models backend-independent; do not expose SeaORM entities, active models, or connections to use cases. Use versioned migrations tested against both backends. Driver selection and a connection URL select a backend, not an automatic data conversion. Devices have no server database or ORM dependency. A broker is not mandatory. Retention and storage limits are explicit configuration, not unlimited logs/output. See [storage policy](stack.md#storage-and-migrations).

## Shared code

The first wire contract now uses `shared/protocol/proto` and the generated `shared/protocol/wire` crate. Service domain/application layers remain independent of these generated DTOs. Only versioned wire contracts and narrowly scoped interoperability components belong there. Client/server domain models, global configuration, utility dumping grounds, and provider-specific auth logic do not.

## Data and errors

Use concrete Rust structs, enums, and newtypes. Use UUID-backed identities for devices, sessions, operations, transfers and proxy sessions; keep operating-system PIDs and external compatibility fields separate. Avoid untyped JSON maps in application/domain code. JSON is a boundary format for MCP.

Return stable error codes with structured details and retryability. Presentations may localize messages; clients must not parse English/Russian prose to determine behavior. Logs correlate device, session, operation, and transfer identifiers without recording credentials or file/terminal contents by default.

OpenTelemetry traces, metrics, logs, and bounded context propagation are mandatory infrastructure capabilities. Runtime composition owns providers/exporters and telemetry configuration; domain/application logic remains independent of the SDK. See the [required OpenTelemetry stack](stack.md#opentelemetry-is-required) for bridges, export, redaction, cardinality, and embedded-client constraints.
