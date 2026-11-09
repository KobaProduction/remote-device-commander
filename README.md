# Remote Device Commander MCP

Remote terminal and file operations for AI agents across Windows, Linux, and embedded Linux devices.

**Status: clean-architecture foundation.** Domain models, application ports, and tested state transitions now exist for client and server. The two executable runtimes still expose only `--version`; network connections, MCP tools, real enrollment, terminal execution, and file I/O are **not** implemented. This is not a deployable remote-control service.

The intended Rust device client initiates an outbound connection to a self-hosted Rust server, which will expose MCP tools to authorized consumers. It will work independently; Briareus can integrate it as an external MCP service.

**Implementation decision:** build our own Rust implementation, using Remote Desktop Commander as the reference for familiar MCP tools and behavior. Prefer Rust for the client, server, protocol, CLI, and adapters; reuse suitable libraries behind explicit interfaces. The [reference projects and research notes](docs/references.md) explain what to study and where the alternatives differ from our requirements.

## First release scope

- Interactive terminals on Windows and Linux: launch, input, output, session listing, termination, and reconnect handling.
- File upload/download in bounded, resumable chunks; base64 at the MCP boundary and binary bytes on the device connection.
- Two interchangeable device transports: bidirectional gRPC and WSS with Protobuf, sharing one application protocol.
- Device enrollment, approval, scoped access, and revocation.
- Generic external OpenID Connect/OAuth integration and an explicit trusted-service integration mode.
- Required OpenTelemetry traces, metrics, and logs with configurable OTLP export and cross-process correlation.

Later desktop builds may add screenshots, input, and clipboard. These capabilities require explicit operator enablement and are excluded from the minimal build.

## Repository

```text
services/client/domain/       Pure identity, connection, session and transfer state
services/client/application/  Device-side use cases and async OS/state ports
services/client/runtime/      rdc-client bootstrap executable
services/server/domain/       Device registry, grants, operations and transfers
services/server/application/  Authorization, administration, queuing and async ports
services/server/runtime/      rdc-server bootstrap executable
docs/                         Architecture, contracts, security and development
```

Each service has independent `domain` and `application` library crates plus a `runtime` binary crate. Application dependencies point only into the local domain; infrastructure libraries are absent from inner layers. Concrete `adapters` crates will be introduced alongside the first actual network, OS and persistence implementations rather than creating empty placeholders. See [implemented architecture and limitations](docs/foundation.md).

## Agent instructions

Read [AGENTS.md](AGENTS.md) before agent-driven work. It routes tasks to the maintained [AI Agent Workflow](https://github.com/ArthurKoba/ai-agent-workflow) skills on demand while keeping the contracts in `docs/` authoritative.

## Documentation

- [Implemented domain/application foundation](docs/foundation.md)
- [System architecture and ownership](docs/architecture.md)
- [Rust library selection, storage, and contracts](docs/stack.md)
- [Protocol, terminal, and file contracts](docs/protocol.md)
- [Authentication, enrollment, and permissions](docs/security.md)
- [Platforms and build profiles](docs/platforms.md)
- [Development and verification](docs/development.md)
- [Reference projects and implementation decision](docs/references.md)

## Build the foundation

Install Rust through rustup. The repository pins its toolchain in `rust-toolchain.toml`.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
cargo build --workspace --locked
cargo run --locked -p rdc-client -- --version
cargo run --locked -p rdc-server -- --version
```

Install the tracked local Git pre-push gate once per checkout:

```sh
git config --local core.hooksPath .githooks
```

The hook runs [`scripts/verify.sh`](scripts/verify.sh), which mirrors the
Rust formatting, lint, test, build and version smoke checks in CI.
Verify the active hook configuration before publishing changes.

Running either executable without `--version` reports the unimplemented runtime and exits unsuccessfully. No listener is opened and no target commands are executed.

## License

[MIT](LICENSE), copyright Arthur Koba.
