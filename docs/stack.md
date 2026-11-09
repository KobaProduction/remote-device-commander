# Rust stack and contract decisions

Reviewed on 2026-11-09 using official documentation, source manifests, and crates.io metadata. This is the selected implementation direction, not a claim that integrations or target builds already work. The bootstrap remains dependency-free. Add libraries with their actual owning adapters and verify the resolved graph, rather than installing every candidate in advance.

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
| Bidirectional gRPC | [Tonic](https://docs.rs/tonic/latest/tonic/) | 0.14.9 | Device transport adapters; Tokio/Hyper/Tower ecosystem |
| Protobuf messages | [Prost](https://github.com/tokio-rs/prost) | 0.14.4 | Generated shared wire contract, not domain objects |
| gRPC Protobuf generation | [tonic-prost-build](https://docs.rs/tonic-prost-build/latest/tonic_prost_build/) and compatible tonic-prost | Match the Tonic release family | Build-time generation/runtime codec; do not assume old tonic-build examples match current releases |
| Outbound WebSocket | [tokio-tungstenite](https://github.com/snapview/tokio-tungstenite) | 0.30.0 | Device WSS adapter; common Prost messages and application dispatch |
| TLS | [rustls](https://github.com/rustls/rustls) | 0.23.46 | Network adapters; select one compatible crypto/root-provider policy and verify small-target footprint |
| External OIDC client | [openidconnect](https://docs.rs/openidconnect/latest/openidconnect/) | 4.1.0 | Server identity adapter, discovery and login flows; no vendor-specific SDK |
| Outbound HTTP | [Reqwest](https://github.com/seanmonstar/reqwest) | 0.13.5 | Identity/HTTP adapters; use the version compatible with selected OIDC/SDK integrations |

Axum handles server WebSockets; tokio-tungstenite is for the device connection. Do not add two independent server WebSocket frameworks. MCP Streamable HTTP is separate from the private device WSS channel. Long-running command output is bounded streaming; a blanket short HTTP request timeout must not kill valid device streams.

Enable only required Cargo features. The minimal device must not pull the HTTP server, MCP SDK, ORM, database drivers, or browser-login implementation. PTY operations that block must be isolated from async worker threads. Rustls providers and native dependencies have different cross-compilation/ABI requirements; "Rust-first" does not mean every transitive dependency is pure Rust.

OIDC login/ID-token handling is not automatically OAuth access-token validation. Implement audience/issuer-aware verification or introspection through a separate application-owned access-verification port as described in [security](security.md). Use the asynchronous HTTP interface and an explicit redirect policy for provider requests.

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

Put authoritative device `.proto` files in `shared/protocol/proto`, generate bindings for both services, and pin codegen/protoc when implementation arrives. Put JSON DTOs/derived schemas in the owning MCP/API adapter. Neither generated message types nor ORM records replace domain/application models. Mapping tests verify consistent operations and errors; do not maintain manually synchronized copies of the device schema.

## Configuration, operations, and tooling

- [config-rs](https://docs.rs/config/latest/config/) 0.15.27 plus Serde: load defaults, optional TOML, environment, then explicit CLI overrides, into narrow typed settings owned by the appropriate runtime. Validate before startup. Do not create a shared global bag of every service's settings. Enable only necessary file-format features. Secrets remain separately supplied and redacted; PostgreSQL connection strings containing passwords are secrets.
- [Clap](https://github.com/clap-rs/clap) 4.6.7: CLI parsing and help for server/client, including explicit server address and capability switches. The client may use a smaller settings loader if a multi-source configuration framework is unnecessary; retain the same precedence and typed validation.
- [tracing](https://github.com/tokio-rs/tracing) 0.1.44 with tracing-subscriber: structured logs/spans and correlation. Add exporters only when a concrete deployment requires them. Avoid raw output/secret logging and a mandatory telemetry service.
- [portable-pty](https://docs.rs/portable-pty/latest/portable_pty/) 0.9.0: preferred first terminal-adapter evaluation, independent of what a reference product chose. Verify PTY/ConPTY lifecycle, child reaping, blocking behavior, and target support before adopting. It is not proof of universal embedded support.
- Cargo workspace, Rust 2024 edition, rustup-pinned toolchain, committed Cargo.lock, rustfmt, Clippy, and Windows/Linux CI already form the build foundation. Do not add a second build system. Extend CI with Protobuf generation checks, affected crate checks, and real SQLite/PostgreSQL migration/repository contracts when those implementations exist.

These selections preserve our own clean architecture. Infrastructure crates stay outside domain/application layers; compatible dependency versions/features are resolved together at implementation time. Candidate evaluation is not copying another project's runtime or installing unneeded features in the minimal client.
