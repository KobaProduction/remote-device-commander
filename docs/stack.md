# Rust stack and contract decisions

Reviewed on 2026-11-09 using official documentation, source manifests, and crates.io metadata. This is the selected implementation direction, not a claim that integrations or target builds already work. The two executable bootstraps remain minimal; the new `rdc-protocol-wire` crate now pins Prost and its build-only generator/protoc dependencies. Add libraries with their actual owning adapters and verify the resolved graph, rather than installing every candidate in advance.

## Selection policy

Choose maintained, widely used components with suitable APIs, licensing, platform support, and dependencies. Activity/download counts are supporting signals, not proof of security or fitness. Do not inherit versions or frameworks from Distant, Tunshell, or another reference application. Prefer compatible stable releases; do not use an unreleased Git branch just because an example does.

The following versions were the stable releases reported by crates.io at review time. They are research observations, not Cargo pins or proof that their combined graph has been built. Pin the toolchain and commit Cargo.lock when integrating; check MSRV, features, transitive versions, advisories, and target compatibility at that point.

## Server and network stack

| Responsibility | Selected component | Observed version | Ownership / reason |
| --- | --- | --- | --- |
| Async tasks, timers, process/network coordination | [Tokio](https://github.com/tokio-rs/tokio) | 1.54.1 | Runtime and async adapters; shared ecosystem for Axum/Tonic, bounded tasks and graceful shutdown |
| HTTP endpoints and server-side WebSocket upgrade | [Axum](https://docs.rs/axum/latest/axum/) | 0.8.9 | Server presentation/transport adapters; typed extractors and Tower integration |
| Middleware | [Tower](https://github.com/tower-rs/tower), appropriate tower-http modules | 0.5.3 (Tower) | Request tracing, concurrency/body limits, authentication boundaries; not domain policy |
| MCP | [Official Rust SDK / rmcp](https://github.com/modelcontextprotocol/rust-sdk) | 3.9.0 | Server MCP adapter; typed tools, schema integration, Streamable HTTP |
| Bidirectional gRPC (deferred compatibility) | [Tonic](https://docs.rs/tonic/latest/tonic/) | 0.14.9 | Existing optional adapter only; exclude from baseline WSS-only client, no assumed parity for new data streams |
| Protobuf messages | [Prost](https://github.com/tokio-rs/prost) | 0.14.4 | Generated shared wire contract, not domain objects |
| gRPC Protobuf generation | [tonic-prost-build](https://docs.rs/tonic-prost-build/latest/tonic_prost_build/) and compatible tonic-prost | Match the Tonic release family | Build-time generation/runtime codec; do not assume old tonic-build examples match current releases |
| Outbound WebSocket | [tokio-tungstenite](https://github.com/snapview/tokio-tungstenite) | 0.30.0 | Device **persistent control WSS + lazy auxiliary data WSS**, sharing Prost messages, TLS identity and route fencing; see [channel contract](data-channel.md) |
| TLS | [rustls](https://github.com/rustls/rustls) | 0.23.46 | Network adapters; select one compatible crypto/root-provider policy and verify small-target footprint |
| External OIDC client | [openidconnect](https://docs.rs/openidconnect/latest/openidconnect/) | 4.1.0 | Server identity adapter, discovery and login flows; no vendor-specific SDK |
| Outbound HTTP | [Reqwest](https://github.com/seanmonstar/reqwest) | 0.13.5 | Identity/HTTP adapters; use the version compatible with selected OIDC/SDK integrations |

Axum handles server WebSockets; tokio-tungstenite is for the device connection. Do not add two independent server WebSocket frameworks. MCP Streamable HTTP is separate from the private device WSS channel. Long-running command output is bounded streaming; a blanket short HTTP request timeout must not kill valid device streams.

Enable only required Cargo features. The minimal device must not pull the HTTP server, MCP SDK, ORM, database drivers, or browser-login implementation. PTY operations that block must be isolated from async worker threads. Rustls providers and native dependencies have different cross-compilation/ABI requirements; "Rust-first" does not mean every transitive dependency is pure Rust.

OIDC login/ID-token handling is not automatically OAuth access-token validation. Implement audience/issuer-aware verification or introspection through a separate application-owned access-verification port as described in [security](security.md). Use the asynchronous HTTP interface and an explicit redirect policy for provider requests.

## External identity and user administration

Use distinct ports for authentication/token verification and identity administration. OIDC/OAuth interoperates across providers for login and tokens; it is not a universal user/role management API. [ZITADEL's API overview](https://zitadel.com/docs/apis/introduction) explicitly separates standard login endpoints from resource-management APIs; [Keycloak's Admin REST API](https://www.keycloak.org/docs-api/latest/rest-api/index.html) exposes its own administrative resources.

| Concern | Selected library / candidate | Observed version | Boundary |
| --- | --- | --- | --- |
| Generic login/discovery/ID tokens | openidconnect, using its supported OAuth2 integration | 4.1.0; oauth2 5.0.0 reviewed | Standard identity adapter; external provider remains configurable |
| JWT access-token verification | [jsonwebtoken](https://docs.rs/jsonwebtoken/latest/jsonwebtoken/) | 11.1.0 | Signature/claims verifier with explicit issuer, audience, algorithm allowlist, expiry, and bounded JWKS refresh; not a login server |
| Opaque access-token verification | OAuth2 introspection using typed responses and asynchronous HTTP | Use compatible OAuth2/Reqwest APIs | Alternative token-verification adapter, with bounded caching and provider-issued service credentials |
| Standard user directory/provisioning | SCIM 2.0 over typed asynchronous HTTP | RFC 7643 / RFC 7644; deployed provider capabilities | Primary administration adapter for supported user operations; reuse the selected HTTP/Serde infrastructure |
| ZITADEL resource management | Community [zitadel Rust client](https://github.com/buehler/zitadel-rust), redirected to smartive/zitadel-rust | 5.7.7 | Optional provider adapter; enable only needed API/service-account features and verify deployed API coverage |
| Keycloak resource management | Community [keycloak Admin REST client](https://github.com/kilork/keycloak) | 26.8.100 | Optional provider adapter; match its generated API version to the deployment and enable only relevant resource groups |

The provider clients are community libraries, not a claim of vendor-maintained SDK support. Reviewed dependency metadata for zitadel 5.7.7 uses Tonic/Prost 0.14 and optional Reqwest 0.12; keycloak 26.8.100 offers Reqwest 0.12/0.13 choices. Configure features and verify the actual dependency graph instead of assuming the newest top-level HTTP client unifies every transitive version. Prefer generated, typed clients where they cover the required calls; fill verified gaps with narrow typed adapters to official API contracts, not untyped HTTP request bags or a fork of an IAM product.

Application-owned `IdentityDirectory` and `IdentityProvisioner` ports separate reading users from authorized administrative changes. Their contracts describe external subject identity, user summaries, and capabilities such as creating/disabling users or assigning grants where supported. Roles, organizations, realms, and groups are not silently treated as equivalent across providers. Advertise unsupported operations explicitly. Scope provider credentials to the intended tenant/project/realm and operations; do not require global ownership for ordinary runtime authentication.

[SCIM 2.0](https://zitadel.com/docs/apis/scim2) is the primary standard for user directory/provisioning operations, rather than requiring a provider SDK for every user operation. ZITADEL implements user lookup/search, creation, update, and deletion under an organization-scoped SCIM endpoint and currently labels it preview. Discover supported schemas/resource types/service capabilities and verify the operations needed by our deployment. Use typed SCIM requests/responses and bounded pagination; do not equate arbitrary SCIM user `roles` attributes with effective provider project-role grants. Provider-specific adapters are extensions only for verified gaps such as project/realm role administration. Do not assume every OIDC provider includes SCIM or compatible extensions. Generic OIDC login must work without the optional administration adapter or administrative credentials. No Keycloak/ZITADEL server is added to this service's deployment by this decision. See [identity ownership](security.md#provider-administration).

## OpenTelemetry is required

OpenTelemetry instrumentation and integration are a required product capability, not an exporter to consider only after deployment. `tracing` remains the Rust event/span facade and bridges into the official [OpenTelemetry Rust implementation](https://github.com/open-telemetry/opentelemetry-rust).

| Component | Observed version | Responsibility |
| --- | --- | --- |
| opentelemetry + opentelemetry_sdk | 0.33.1 | Telemetry APIs, resources, trace/log providers and meter provider |
| [opentelemetry-otlp](https://docs.rs/opentelemetry-otlp/latest/opentelemetry_otlp/) | 0.33.1 | Traces, metrics, and logs exported through standard OTLP |
| [tracing-opentelemetry](https://docs.rs/tracing-opentelemetry/latest/tracing_opentelemetry/) | 0.34.0 | Bridge tracing spans to OpenTelemetry traces |
| [opentelemetry-appender-tracing](https://docs.rs/opentelemetry-appender-tracing/latest/opentelemetry_appender_tracing/) | 0.33.1 | Bridge tracing events to OpenTelemetry log records, including trace/span correlation |

Reviewed dependency metadata confirms tracing-opentelemetry 0.34.0 targets OpenTelemetry 0.33, while the log appender targets 0.33.1. Resolve and test that family together. tracing-opentelemetry alone is not an OTLP log pipeline. Prefer explicit OpenTelemetry metric instruments over accidental metrics extracted from arbitrary log fields. The official project currently distinguishes stable logs/metrics from beta trace APIs/SDK/exporter; do not describe every signal as stable or blindly copy examples from older release families.

The server must initialize all three signal pipelines, with bounded batching, export timeouts, sampling/cardinality limits, and graceful flush/shutdown. Support standard OTEL endpoint/protocol/resource configuration. OTLP can target an external Collector or compatible backend such as SigNoz; the product does not require its own telemetry service/container, vendor-specific exporter, or hardcoded backend address. Export destination and credentials are deployment configuration; telemetry backend failure must not block shell execution or grow an unbounded queue. Suppress exporter self-logging loops.

Instrument MCP/API requests, authorization outcome, device connect/disconnect/reconnect, operation dispatch/execution, transfer lifecycle, and persistence latency. Resource identity includes stable service name/version, instance identity, and deployment environment. Metrics use bounded dimensions such as operation, transport, backend, and outcome; device/user/operation UUIDs belong in appropriately controlled traces/logs, not unbounded metric labels. Redact credentials, command arguments, paths, terminal content, and file payloads by default. Audit retention remains separate from sampled operational traces.

Client instrumentation and cross-process context propagation are required too. Carry validated, size-bounded W3C trace context in HTTP/gRPC metadata and the versioned private envelope for multiplexed device operations; context never grants authorization. Keep telemetry out of domain models. Choose direct OTLP export or an authenticated, bounded server-mediated telemetry adapter according to measured embedded budgets; do not pull the server/MCP/ORM stack into the client to obtain telemetry. Collector availability is not a precondition for running an approved device.

The server records actual MCP tool outcomes and HTTP admission outcomes at the adapter boundary using `rdc.requests` (counter) and `rdc.request.duration` (histogram in milliseconds). The bounded dimensions are transport, operation and outcome. HTTP names come from fixed route templates; no raw request paths, query values, tool arguments, output or identity IDs enter those dimensions. A successful streamed HTTP admission is not a successful stream completion. WSS proof/attach and pairing exchange use the same operation instruments; successful exchange does not imply pairing approval. Accepted WSS sockets have separate `rdc.wss.active_channels`, `rdc.wss.channel.events` and `rdc.wss.channel.duration` instruments. These count control/data channels, not unique devices. The bounded disconnect reason describes the observed boundary; combined idle/revalidation paths do not claim a precise underlying cause.

The native client measures monotonic control-command handler duration
(including local dispatch and queue overhead, not terminal process lifetime)
and returns the optional diagnostic `handler_duration_us` in the matching
authenticated result. This is a server-mediated adapter: the server exports
`rdc.client.command.reports` and `rdc.client.command.handler.duration` (ms)
using only fixed command/outcome dimensions. Reports are advisory and
bounded to the 30-second reply budget; absent/oversized reports are ignored
without changing business results. The server injects SDK-generated W3C
traceparent into the existing command TraceContext, retains the expected
context and records whether the client echoed it on the matched reply.
The `rdc.device.command` span measures the server-side command roundtrip;
the measured client duration is a separate attribute and histogram. This
is not an independently exported device span or proof of OS effect.
No collector credentials, additional SDK dependency, baggage or separate
device telemetry connection are required. Data-stream handler timing and
independent client-side lifecycle telemetry remain separate work.

Runtime handles Unix SIGTERM and Ctrl+C, drains listeners with a bounded deadline and attempts all three provider flushes. Export failure is reported locally and does not replace the actual service shutdown outcome. No collector availability check grants or denies device operations.

Acceptance must demonstrate correlated traces across MCP/server/device, metric export, real OTLP log records with trace correlation, queue limits during collector failure, redaction, and shutdown flushing. The opt-in [actual receiver fixture](../scripts/test-live-telemetry.mjs) exercises real server operations and WSS channels; server-side correlation alone does not establish client instrumentation or cross-process trace propagation.

## Storage and migrations

Select [SeaORM](https://www.sea-ql.org/SeaORM/docs/index/) with SeaORM Migration. SeaORM 2.0.4 was current at review and its [manifest](https://github.com/SeaQL/sea-orm/blob/2.0.4/Cargo.toml) uses SQLx 0.9.0. Both report Rust 1.94 as their minimum, compatible with our pinned Rust 1.95 toolchain at the declared-version level. Actual compilation remains to be verified when dependencies are added.

- **SQLite is the default.** Persist one database file under the server data directory on a local volume. No external database process/container or database credentials are required for this mode.
- **PostgreSQL is supported as an optional direction.** Use it for installations whose measured workload exceeds SQLite write concurrency or whose operating model needs an external database. A large number of online devices alone is not a sufficient reason: heartbeat/output persistence frequency and write contention matter.
- Standard server builds should include SQLite and PostgreSQL drivers so an operator can select the backend through a typed connection setting such as `RDC_DATABASE_URL`. SQLite-only server builds may omit the PostgreSQL driver. These are intended build profiles, not existing Cargo features. No database library enters the client.
- [SeaORM supports both backends and Tokio](https://www.sea-ql.org/SeaORM/docs/install-and-config/database-and-async-runtime/). Enable the selected SQLx drivers and Tokio/TLS configuration explicitly; do not enable every ORM feature or MySQL/GraphQL support by default.
- Repository ports expose typed domain/application results. SeaORM entities, active models, transactions, and database errors stay inside persistence adapters. The ORM is not the domain model.
- Use [versioned SeaORM migrations](https://www.sea-ql.org/SeaORM/docs/migration/setting-up-migration/) for both backends. Run required migrations before serving traffic, fail visibly on errors, and serialize schema changes. Disable automatic schema synchronization as a production migration strategy. Test fresh databases and upgrades from previously shipped schemas; use portable column/constraint definitions and explicit backend branches when necessary.
- Changing the connection setting selects an existing/new database; it does not move data from SQLite to PostgreSQL. Data conversion, backup/restore, and multi-replica routing are separate concerns. No transfer utility is being added in this foundation.

For SQLite, configure and test WAL, foreign keys, a bounded busy timeout and connection pool, short write transactions, and bounded writes. [SQLite WAL](https://sqlite.org/wal.html) permits readers alongside a writer but retains a single writer and requires same-host shared-memory access. Do not place the WAL database on a network filesystem or share it across server hosts. Back up consistently using a supported SQLite backup/checkpoint procedure; copying only the active main file can omit WAL data.

Persist device/enrollment/access metadata, credential metadata, operation state, and bounded audit/transfer metadata as needed. Terminal buffers and transferred file contents do not become an unbounded SQL message queue. SQLite support through SQLx uses the SQLite native library; it does not require or justify writing a new SQLite engine in Rust.

Direct [SQLx](https://docs.rs/sqlx/latest/sqlx/) was considered: it is a strong async SQL toolkit, but not an ORM. SeaORM is selected for the requested portable entity/query layer and migrations over the same driver ecosystem. [Diesel](https://github.com/diesel-rs/diesel) is another established ORM, but would introduce a different query/runtime approach. Do not run two ORM/migration systems side by side.

## Typed contracts and validation

There is no need to recreate Python/Pydantic or add Python for validation. The Rust boundary stack composes established tools:

| Task | Component | Observed version | Rule |
| --- | --- | --- | --- |
| Typed serialization/deserialization | [Serde](https://serde.rs/) + [serde_json](https://github.com/serde-rs/json) | 1.0.229 / 1.0.154 | Concrete structs/enums; JSON value bags remain at unavoidable SDK boundaries |
| MCP JSON Schema | [Schemars](https://docs.rs/schemars/latest/schemars/) | 1.2.3 | Derive schemas from the same boundary structs; use the SDK-compatible release/re-export |
| Declarative input constraints | [Validator](https://docs.rs/validator/latest/validator/) | 0.21.0 | Explicit validation of length/range/custom boundary rules; deserializing does not call validation automatically |
| Shared device wire types | Prost-generated Rust | See above | One versioned Protobuf schema for both endpoints/transports |

Schemars generates schemas; it does not execute them as runtime validators. Serde checks the declared data shape; it does not establish access rights or business validity. Validator supplies boundary checks, while smart constructors/newtypes and domain policies enforce invariants across every transport. Do not duplicate permission/path/operation rules in JSON and Protobuf handlers. Keep advertised JSON Schema constraints aligned with actual checks through contract tests; do not assume validation attributes propagate into schemas automatically.

MCP is JSON-RPC because that is the external interface. The device channel is Protobuf because both gRPC and binary WSS can share typed messages, efficient byte payloads, and a versioned schema. No universal performance claim is made without measurement; Protobuf still needs limits and semantic validation, and JSON remains useful for external MCP inspection. Base64 exists only at JSON file-transfer boundaries; private transport uses bytes.

Authoritative device `.proto` files now live in `shared/protocol/proto`; `shared/protocol/wire` generates the shared adapter DTOs with pinned codegen/protoc. Both service adapters must consume that same contract. Put JSON DTOs/derived schemas in the owning MCP/API adapter. Neither generated message types nor ORM records replace domain/application models. Mapping tests verify consistent operations and errors; do not maintain manually synchronized copies of the device schema.

## Configuration, operations, and tooling

The owner-selected Vue/TypeScript/FSD, shadcn-vue, Pinia persistence and strict Biome frontend stack is owned by [the frontend contract](frontend.md). Server HTTP OpenAPI export and generated TypeScript transport types are owned by [the HTTP API contract](http-api.md). These additions are documented requirements; the current Cargo bootstrap has no frontend dependencies, OpenAPI exporter or frontend quality scripts.

- [config-rs](https://docs.rs/config/latest/config/) 0.15.27 plus Serde: load defaults, optional TOML, environment, then explicit CLI overrides, into narrow typed settings owned by the appropriate runtime. Validate before startup. Do not create a shared global bag of every service's settings. Enable only necessary file-format features. Secrets remain separately supplied and redacted; PostgreSQL connection strings containing passwords are secrets.
- [Clap](https://github.com/clap-rs/clap) 4.6.7: CLI parsing and help for server/client, including explicit server address and capability switches. The client may use a smaller settings loader if a multi-source configuration framework is unnecessary; retain the same precedence and typed validation.
- [tracing](https://github.com/tokio-rs/tracing) 0.1.44 with tracing-subscriber: structured events/spans bridged into the mandatory [OpenTelemetry pipelines](#opentelemetry-is-required). The collector/backend is configured externally; instrumentation is not deferred. Keep local diagnostic output useful without duplicating exported records.
- [portable-pty](https://docs.rs/portable-pty/latest/portable_pty/) 0.9.0: preferred first terminal-adapter evaluation, independent of what a reference product chose. Verify PTY/ConPTY lifecycle, child reaping, blocking behavior, and target support before adopting. It is not proof of universal embedded support.
- Cargo workspace, Rust 2024 edition, rustup-pinned toolchain, committed Cargo.lock, rustfmt, Clippy, and Windows/Linux CI already form the build foundation. Do not add a second build system. Extend CI with Protobuf generation checks, affected crate checks, and real SQLite/PostgreSQL migration/repository contracts when those implementations exist.

These selections preserve our own clean architecture. Infrastructure crates stay outside domain/application layers; compatible dependency versions/features are resolved together at implementation time. Candidate evaluation is not copying another project's runtime or installing unneeded features in the minimal client.
