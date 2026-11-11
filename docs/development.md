# Development

## Foundation status

The workspace contains two dependency-free bootstrap binaries. Their only successful invocation is `--version`; other invocations return a clear not-implemented message. There are no remote listeners, protocol implementations, domain models, or behavioral tests yet.

This deliberately keeps the initial foundation small. Add domain/application crates and their dependency boundaries before implementing execution, registry, or access logic. Add shared generated contracts only with the first real Protobuf schema. Implement adapters against application-owned Rust traits rather than duplicating use cases per transport.

Follow the [stack decision](stack.md) when adding dependencies. It records independently reviewed library choices, default SQLite and optional PostgreSQL, schema ownership, and tooling. These choices do not mean dependencies have already been added or integration-tested. Add the compatible versions and minimal features to the owning crates with the first real implementation, then commit the resulting lockfile. Reference application dependency lists are not templates for our manifests.

## Serena and complexity guardrails

The project-specific [AGENTS rule](../AGENTS.md#mandatory-serena-development-gate) requires a working dedicated Serena MCP project and Rust language server for every source edit/refactor. Any missing LSP or broken semantic edit is a **development blocker**, not an invitation to use a terminal editor. Only the project owner can explicitly authorize a task-specific exception.

Clippy's workspace lint `cognitive_complexity` is **denied**, with `cognitive-complexity-threshold = 15` in the repository's [`clippy.toml`](../clippy.toml). This is cognitive-complexity scoring, not a literal limit of 15 statements. Use smaller functions and focused application/domain boundaries rather than suppressing the lint. Rust type checking is performed by `cargo check --workspace --all-targets --locked` and the build. The common `scripts/verify.sh` is the source of truth for the full hook/CI gate.

## Local checks

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
```

The pinned toolchain and committed Cargo.lock make the build reproducible at the Rust dependency level. CI runs these checks and executable version smoke checks on Windows and Linux for source/tooling changes; Markdown-only changes do not trigger CI. GitHub Actions is a build verification service, not part of the RDC runtime or remote command execution. A passing bootstrap build proves no terminal/network behavior; the empty behavioral test suite is not functional acceptance.

During development, run checks for the affected package/behavior and batch related changes. Run the final workspace suite once before publication. Avoid repeated full-system runs without new evidence or changes.

## Code contracts

- Use typed domain/application models and explicit error enums; validate untrusted input at adapters.
- Domain code does not import transport, SDK, persistence, or OS execution implementations.
- Keep dependencies minimal and scoped to the owning crate; no server dependency through a shared client crate.
- Keep functions focused; split mixed responsibilities and long control flows rather than hiding them behind a generic dispatcher. Add measurable complexity checks when substantive logic arrives.
- Unsafe Rust is forbidden by default. Any OS integration requiring it needs a narrowly isolated, reviewed exception with documented safety invariants.
- Production `unwrap`/`expect` is denied. Handle external failures explicitly and preserve useful error context.
- Do not log credentials or raw content by default. Examples use placeholders, not a particular node/domain/provider.

## First functional acceptance

The first vertical slice must enroll an approved Windows and Linux client, list it through MCP, execute a terminal command, interact with/read/terminate multiple explicitly identified terminal sessions, transfer a file in each direction by `transfer_uuid`, and reach a device-local **loopback** HTTP/MCP server through `proxy_session_uuid` **only when the device client is launched with the explicit opt-in proxy flag**. Run this against both gRPC and WSS with the same behavior contracts.

Include rejected/unapproved/revoked devices, denied users, ordinary per-device caller authorization across a shared access context, missing/wrong session IDs, disconnect/reconnect, duplicate commands, indeterminate post-crash outcomes, process exit and reaping, output gaps/backpressure, corrupt/out-of-order chunks, traversal/symlink paths, transfer expiry, proxy-off refusal even when the server sends a request, proxy-on loopback-only routing, denied remote/LAN destinations, and MCP POST/SSE compatibility. Verify that GUI capabilities remain unavailable unless explicitly built and enabled.

Verify mandatory OpenTelemetry with a real OTLP receiver: correlated server/device traces, metrics, log records, redaction, bounded collector-failure behavior, and shutdown flushing. Verify OIDC without provider-admin credentials; test enabled provisioning adapters independently with their advertised capabilities and scoped service credentials. These are future implementation acceptance checks, not tests added to the bootstrap.

The initial work is terminal/files, startup-optional HTTP proxy, enrollment, and interoperability. Desktop automation and a rich operator panel follow later. Architecture documents describe requirements, not promises that these features are already implemented.

## Reference material

- [Reference projects and implementation decision](references.md): source links, reuse candidates, limitations, and the decision to implement our own Rust product.
- [Reference MCP tool implementation](https://github.com/wonderwhy-er/DesktopCommanderMCP): tool schemas and observable behavior; do not inherit its cloud architecture. Preserve compatibility through explicit mappings and behavioral fixtures.
- [gRPC concepts](https://grpc.io/docs/what-is-grpc/core-concepts/).
- [Rust target support](https://doc.rust-lang.org/rustc/platform-support.html).
- [OpenIPC toolchains](https://github.com/OpenIPC/toolchains).
- [libcurl WebSocket API](https://curl.se/libcurl/c/libcurl-ws.html).
- [MCP authorization (2026-07-28)](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization): verify the selected MCP client/SDK revision and migration requirements before implementation; older versions are not automatically supported.
