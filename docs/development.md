# Development

## Foundation status

The workspace contains six crates: client/server `domain`, `application` and `runtime`. Domain code implements UUID-backed entity identities, state transitions and basic invariants. Application code defines asynchronous ports, server authorization/approval/queueing scenarios, and client session/transfer state tracking. In-memory port-contract tests cover denied access, revocation, duplicate requests, concurrent-state guards and contiguous cursors. See [foundation map](foundation.md).

The two executable runtimes remain nonfunctional bootstraps. Their only successful invocation is `--version`; other invocations return a not-implemented message. There are no remote listeners, protocol implementations, OS execution, authentication adapters, migrations or real file transfer. A passing unit test is not proof of remote-control functionality.

Introduce concrete adapters only alongside the first real behavior. Add shared generated contracts only with the first versioned Protobuf schema. Keep OS, network and database SDKs outside domain/application crates.

Follow the [stack decision](stack.md) when adding dependencies. It records independently reviewed library choices, default SQLite and optional PostgreSQL, schema ownership, and tooling. These choices do not mean dependencies have already been added or integration-tested. Add the compatible versions and minimal features to the owning crates with the first real implementation, then commit the resulting lockfile. Reference application dependency lists are not templates for our manifests.

## Local checks

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
```

The pinned toolchain and committed Cargo.lock make the build reproducible at the Rust dependency level. CI runs these checks and executable version smoke checks on Windows and Linux. Unit and in-memory port tests verify the stated invariants only; they do not establish network/OS behavior or runtime acceptance.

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

The first vertical slice must enroll an approved Windows and Linux client, list it through MCP, execute a terminal command, interact with/read/terminate a session, and transfer a file in each direction. Run this against both gRPC and WSS with the same behavior contracts.

Include rejected/unapproved/revoked devices, denied users, disconnect/reconnect, duplicate commands, indeterminate post-crash outcomes, process exit and reaping, output gaps/backpressure, corrupt/out-of-order chunks, traversal/symlink paths, and transfer expiry. Verify that GUI capabilities remain unavailable unless explicitly built and enabled.

Verify mandatory OpenTelemetry with a real OTLP receiver: correlated server/device traces, metrics, log records, redaction, bounded collector-failure behavior, and shutdown flushing. Verify OIDC without provider-admin credentials; test enabled provisioning adapters independently with their advertised capabilities and scoped service credentials. These are future implementation acceptance checks, not tests added to the bootstrap.

The initial work is terminal/files, enrollment, and interoperability. Desktop automation and a rich operator panel follow later. Architecture documents describe requirements, not promises that these features are already implemented.

## Reference material

- [Reference projects and implementation decision](references.md): source links, reuse candidates, limitations, and the decision to implement our own Rust product.
- [Reference MCP tool implementation](https://github.com/wonderwhy-er/DesktopCommanderMCP): tool schemas and observable behavior; do not inherit its cloud architecture. Preserve compatibility through explicit mappings and behavioral fixtures.
- [gRPC concepts](https://grpc.io/docs/what-is-grpc/core-concepts/).
- [Rust target support](https://doc.rust-lang.org/rustc/platform-support.html).
- [OpenIPC toolchains](https://github.com/OpenIPC/toolchains).
- [libcurl WebSocket API](https://curl.se/libcurl/c/libcurl-ws.html).
- [MCP authorization](https://modelcontextprotocol.io/specification/2025-06-18/basic/authorization): recheck the applicable specification when implementing.
