# Remote Device Commander MCP

Remote terminal, file transfer and device-local HTTP proxy for AI agents across Windows, Linux, and embedded Linux devices.

**Status: architecture and build foundation.** The workspace builds two bootstrap executables; remote connections, MCP tools, enrollment, terminal execution, file transfer and HTTP reverse proxy are not implemented yet. This is not a deployable remote-control service.

The intended Rust device client will open an outbound connection to a self-hosted Rust server. The server will expose MCP tools to authorized consumers. It works independently; Briareus can integrate it as an external MCP service.

**Frontend decision:** the operator web application will use Vue 3, strict TypeScript, Feature-Sliced Design, shadcn-vue and Pinia with selective persistence. Its typed HTTP client will be generated from the server's OpenAPI contract. See [frontend architecture](docs/frontend.md) and [HTTP API ownership](docs/http-api.md). No frontend package or HTTP API exists in this bootstrap yet.

**Implementation decision:** build our own Rust implementation, using Remote Desktop Commander as the reference for familiar MCP tools and behavior. Prefer Rust for the client, server, protocol, CLI, and adapters; reuse suitable libraries behind explicit interfaces. The [reference projects and research notes](docs/references.md) explain what to study and where the alternatives differ from our requirements.

## First release scope

- Multiple interactive terminal sessions on Windows and Linux, addressed by explicit `terminal_session_uuid` (no implicit default): launch, input, output, list, terminate and reconcile after reconnect.
- File upload/download identified by `transfer_uuid`, in bounded resumable chunks; base64 at the MCP boundary and binary bytes on the device connection.
- Device-local HTTP/MCP reverse proxy over the existing outbound connection, **disabled by default**. Proposed `rdc-client --enable-http-proxy` opt-in flag at device startup (not implemented yet); when enabled, `proxy_session_uuid` identifies an active proxy route.
- Two interchangeable device transports: bidirectional gRPC and WSS with Protobuf, sharing one application protocol.
- Device enrollment, approval, normal per-device access, optional shared `AccessSession` as a management context (not a new role/permission layer), and revocation; `DeviceGroup` excluded from MVP.
- Generic external OpenID Connect/OAuth integration and an explicit trusted-service integration mode.
- Required OpenTelemetry traces, metrics, and logs with configurable OTLP export and cross-process correlation.

Later desktop builds may add screenshots, input, and clipboard. These capabilities require explicit operator enablement and are excluded from the minimal build.

## Repository

```text
services/client/    Rust device executable; separate build and dependencies
services/server/    Rust MCP/control server executable
docs/              Architecture, contracts, security, targets, and development
```

Each service will separate domain, application, adapters, and runtime into crates as those implementations arrive. The current entry points contain no business logic. No empty adapter trees or speculative shared utility packages are included.

## Documentation

- [Conceptual entities and colored ER diagrams (design proposal)](docs/system-model.md)
- [HTTP reverse proxy to local services / MCP (design proposal)](docs/http-proxy.md)
- [System architecture and ownership](docs/architecture.md)
- [Vue frontend, FSD and state ownership](docs/frontend.md)
- [Server HTTP API and generated TypeScript contracts](docs/http-api.md)
- [Rust library selection, storage, and contracts](docs/stack.md)
- [Protocol, terminal, and file contracts](docs/protocol.md)
- [Reference MCP compatibility profiles and complete observed inventory](docs/mcp-compatibility.md)
- [Authentication, enrollment, and permissions](docs/security.md)
- [Platforms and build profiles](docs/platforms.md)
- [Development and verification](docs/development.md)
- [Reference projects and implementation decision](docs/references.md)

## Agent workflow and local quality gate

Agents start from [AGENTS.md](AGENTS.md), which routes on demand to the
canonical [AI Agent Workflow](https://github.com/ArthurKoba/ai-agent-workflow)
skills and the appropriate project contracts. The workflow is **linked, not
vendored**; read selected upstream skills fully when needed.

For another machine or a fresh local agent, follow the [local agent handoff and checkout bootstrap](docs/development.md#local-agent-handoff-and-checkout-bootstrap) **before editing source**. The checked-in repository owns durable project context; Serena registration, Rust toolchains and Git hook activation must be checked for each local checkout.

**Serena MCP is mandatory for all source-code development and refactoring.** Reuse the dedicated `remote_device_commander` MCP connection for the actual checkout, using native project/path selection or wrapper registration as exposed; [`.serena/project.yml`](.serena/project.yml) owns its native project configuration. Require a working Rust LSP before editing. Without Serena, code work is blocked unless the owner explicitly approves a task-specific exception. See [AGENTS.md](AGENTS.md#mandatory-serena-development-gate).

The strict Rust gate includes `cargo fmt`, static type checking (`cargo check`), Clippy (including **maximum cognitive complexity 15**), tests, build and executable smoke checks. There is no separate dynamic type checker needed for Rust.

New behavior in the Rust client, server and frontend follows [test-driven development](docs/development.md#test-driven-development): demonstrate a failing behavior test, implement the smallest passing change, then refactor. Frontend and dependency-boundary gates are required at their first implementation; they are not enforced by the current Rust-only script.

Enable the tracked, fail-closed Git pre-push hook in every new checkout:

```sh
git config --local core.hooksPath .githooks
./scripts/verify.sh
```

The hook and CI use the same script; Git hooks are not automatically enabled
by simply cloning the repository. GitHub Actions runs for source/tooling changes,
**not for Markdown-only documentation changes**. It checks formatting, Clippy,
tests, build and bootstrap version commands; it neither launches RDC on a device
nor performs remote operations.

## Build the foundation

Install Rust through rustup. The repository pins its toolchain in `rust-toolchain.toml`.

```sh
cargo build --workspace --locked
cargo run -p rdc-client -- --version
cargo run -p rdc-server -- --version
```

Running either executable without `--version` reports the unimplemented runtime and exits unsuccessfully. No listener is opened and no target commands are executed.

## License

[MIT](LICENSE), copyright Arthur Koba.
