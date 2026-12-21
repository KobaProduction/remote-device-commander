# Development

## Development scope

The server, native client, shared wire and frontend have independent ownership and an integrated quality gate. Develop against application-owned typed ports, not duplicate use cases per transport. The WSS control/data path, local integration fixtures and hosted development instance are available for scoped functional checks. See [Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10) for actual runtime/target evidence and remaining work; source/tests own behavior.

Follow the [stack decision](stack.md) when adding dependencies. Add only justified compatible versions and minimal features to the owning crates, with tracked lockfiles. Reference application dependency lists are not templates for our manifests.

## Serena and complexity guardrails

The project-specific [AGENTS rule](../AGENTS.md#mandatory-serena-development-gate) requires a working dedicated Serena MCP project and Rust language server for every source edit/refactor. Any missing LSP or broken semantic edit is a **development blocker**, not an invitation to use a terminal editor. Only the project owner can explicitly authorize a task-specific exception.

Clippy's workspace lint `cognitive_complexity` is **denied**, with `cognitive-complexity-threshold = 15` in the repository's [`clippy.toml`](../clippy.toml). This is cognitive-complexity scoring, not a literal limit of 15 statements. Use smaller functions and focused application/domain boundaries rather than suppressing the lint. Rust type checking is performed by `cargo check --workspace --all-targets --locked` and the build. The common `scripts/verify.sh` is the source of truth for the full hook/CI gate.

## Local agent handoff and checkout bootstrap

Use the **checked-in repository as the canonical handoff**, not previous chat
history or a copied assistant prompt. The agent's startup entry is
[AGENTS.md](../AGENTS.md); read it completely, then route to the selected
AI Agent Workflow skills, project contracts and the active [Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10). Use [Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10) for remaining architectural decisions and scope. Verify supported operations against source/tests and recorded acceptance rather than design proposals or earlier chat snapshots.

For **each new checkout**, not just this shared Server workspace:

1. Clone/fetch the private repository with the operator-authorized Git identity,
   work on `main` only where repository permissions allow, inspect
   `git status --short --branch`, `git rev-parse HEAD` and
   `git fetch origin main` before assuming the checkout is current.
   Preserve any local changes rather than overwriting them.
2. Install the Rust version pinned by the [server toolchain](../services/server/rust-toolchain.toml) and [client toolchain](../services/client/rust-toolchain.toml)
   through the local approved toolchain manager. Ensure `rustfmt`, `clippy`
   and `rust-analyzer` are available **to the Serena process**; a tool
   installed on a different machine/container is not evidence that it is
   accessible. Confirm `rustc --version` and `rust-analyzer --version`.
3. Reuse the configured `remote-device-commander` MCP connection for this exact
   **checkout path**. Inspect the actual exposed surface: a registration wrapper
   may provide `register_project(project_id="remote-device-commander",
   folder="<absolute path visible to Serena>")`; native Serena instead uses
   project/path selection such as `activate_project` or an existing startup
   selection. Do not call a nonexistent wrapper method. The native name in
   [`.serena/project.yml`](../.serena/project.yml) is currently
   `remote-device-commander`, matching the MCP wrapper registration ID.
   The selected path and process are local runtime state, not copied by Git.
   Verify the actual path, `get_current_config` status `ready`, and a symbol
   lookup/overview in `services/client/src/main.rs` or
   `services/server/src/main.rs` before any code edits. Reuse the project; if
   registration/access is missing, route that infrastructure gap to its owner
   rather than starting a duplicate server or editing another checkout.
4. If a laptop checkout is **not mounted/visible to the configured remote
   Serena MCP**, do not point Serena at the old shared Server checkout and
   edit laptop files independently. Connect a supported local Serena MCP
   to the laptop checkout or make the actual checkout visible through an
   authorized workspace mount. If LSP/project access fails, **stop code work**;
   only the owner may approve a specific exception.
5. Enable tracked Git hooks in this checkout and run the same gate CI uses:

   ```sh
   git config --local core.hooksPath .githooks
   git config --local --get core.hooksPath
   ./scripts/verify.sh
   ```

   The executable [`.githooks/pre-push`](../.githooks/pre-push) invokes
   `scripts/verify.sh` and preserves any authorized transport guard. It
   **must fail closed**: a failing lint/type/test/build step blocks a
   normal `git push`. CI independently executes the gate on every Nightly push to `main` and on applicable pull requests; native target candidate workflows are separate.
   Local hooks are not automatically installed by `git clone` and
   cannot prevent bypass via API mutation; do not disable them.
6. The quality gate enforces `cargo fmt --check`, `cargo check`,
   Clippy with warnings as errors and
   `cognitive-complexity-threshold = 15`, `cargo test`, `cargo build`
   and both executable version smoke checks. Rust provides static type
   checking; the Rust services need no separate dynamic type checker.
   The integrated gate also enforces frontend TypeScript/SFC checks, lint, FSD, architecture and generated HTTP contract checks.
   Credentials and machine-specific Serena state must never be committed.

No external identity provider, existing server deployment, privileged shell,
or local-login application is automatically configured by checking out this
repository. This handoff documents **how the agent prepares its own checkout**; it does not
claim that every laptop already has working Serena and Rust toolchains.

## Local checks

```sh
(cd services/server && cargo fmt --all -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --all-targets --locked)
(cd services/client && cargo fmt --all -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --all-targets --locked)
(cd services/frontend && bun run typecheck && bun run test && bun run build)
```

Each service's pinned toolchain and Cargo.lock make its build reproducible at the Rust dependency level. The current GitHub Actions workflow checks Linux; the same quality gate also runs on the authorized server workspace before publication. Windows native acceptance requires separate authorized target evidence; Markdown-only pull requests skip the direct Release checks workflow, while every push to `main` triggers Nightly. GitHub Actions is a build verification service, not part of the RDC runtime or remote command execution. A passing build or smoke test is not terminal/network acceptance; use the relevant behavioral and live fixtures.

During development, run checks for the affected package/behavior and batch related changes. Run the final workspace suite once before publication. Avoid repeated full-system runs without new evidence or changes.

## Opt-in local end-to-end acceptance (Linux, no Docker)

The black-box [live WSS/MCP test](../scripts/test-live-wss-e2e.mjs) launches
actual `rdc-server` and `remote-device-commander` binaries plus a local MCP service,
using isolated SQLite and separate generated encryption roots, dynamically allocated loopback ports, a
temporary TLS-terminating test proxy, a signed P-256 CSR and approved
device private key. It calls the official `rmcp` SDK using MCP 2026-07-28
through the local Gateway and **both P-256 proof-authenticated WSS channels**; the local SSE target holds its response open
while another HTTP request completes on the same data socket. Finally the
client restarts without its proxy flag and the Gateway must deny HTTP.

```sh
CARGO_BUILD_JOBS=1 cargo build --locked --manifest-path services/server/Cargo.toml
CARGO_BUILD_JOBS=1 cargo build --locked --manifest-path services/client/Cargo.toml
CARGO_BUILD_JOBS=1 cargo test --locked --manifest-path services/server/Cargo.toml -p rdc-server-adapters --test mcp_smoke --no-run
node scripts/test-live-wss-e2e.mjs
```

Requires `openssl` and the pinned Node.js 24.19.0 host tooling; no Docker or external PostgreSQL instance.
Only temporary host-local listeners and files are created; the script
terminates its own processes and deletes generated private keys and SQLite
state even when a check fails. This is a **single-host Linux integration
fixture**, not proof of remote Windows/Linux hardware interoperability or
public OAuth deployment. The test remains opt-in rather than adding
platform-specific process orchestration to Windows CI.

## Opt-in actual operational telemetry acceptance

After building the current native debug server and client in their native
Cargo target directories, run:

```sh
node scripts/test-live-telemetry.mjs
RDC_E2E_TELEMETRY_WSS=1 node scripts/test-live-telemetry.mjs
```

The first command launches an isolated actual server and a local OTLP/HTTP
JSON receiver. It checks success/error tool outcomes, authenticated and denied
HTTP requests, counts/latency, correlated server traces and logs, payload
redaction, SIGTERM flush, and continued MCP operation with a collector that
returns HTTP 503. The second additionally runs the existing signed-key
TLS/WSS E2E with telemetry enabled and verifies control/data admission,
connect/disconnect events, channel lifetime, final active-channel counts and
an explicit revoked-key reconnect denial. It requires the Linux E2E
prerequisites and built native binaries. The fixtures resolve native target and intermediate build directories through
Cargo metadata. Use `RDC_E2E_SERVER_BINARY`, `RDC_E2E_CLIENT_BINARY` and
`RDC_E2E_MCP_SMOKE_BINARY` only for explicitly selected debug executables. Neither fixture reads production
credentials or calls a production collector. These tests are server-side
operational evidence, not proof of device-originated OTLP or deployed SigNoz
acceptance.

## Test-driven development

New behavior in the Rust client, Rust server and Vue frontend follows **red -> green -> refactor**. This is the owner's selected development method, starting with the first functional slice; it does not authorize broad implementation before the architecture gate.

1. Define one observable behavior, its boundary and success/failure examples. Write the smallest meaningful test and run it to confirm failure for the intended missing behavior, not a broken environment or unrelated compile error. For a new Rust API, a necessary compile failure can precede a minimal stub; then demonstrate a failing behavioral assertion before completing the implementation.
2. Implement only enough to pass that test. Prefer application-owned in-memory/fake ports for deterministic use-case tests; do not mock every internal call or add production abstractions solely for a mock.
3. Refactor while the affected tests stay green. Check relevant type/lint/architecture constraints in batches, then move to the next behavior. Capture the red failure and green outcome in the task handoff without committing deliberately broken code or creating execution-log documents.

Rust domain/application tests exercise invariants and use cases through typed ports. Adapter tests prove OS, protocol, storage and HTTP behavior at their actual boundary. Run the current core terminal contract against its supported adapters; prioritize the **WSS-only control** and **two-WSS data** behavior. Keep separately scoped gRPC compatibility tests for functionality still advertised by that optional transport, rather than claiming unimplemented feature parity. Frontend tests use Vitest/Vue Test Utils and Pinia test helpers for observable component/store/adapter behavior; Playwright covers selected real browser flows. Add a regression test before fixing a behavioral bug. Documentation-only edits and purely mechanical changes do not need artificial tests.

Focused red/green checks cover the changed package, test or UI slice; batch related changes. Run one final complete relevant gate before commit/publication or handing off changes. Acceptance includes denied/error/reconnect cases, not just success or snapshot counts. Functional client/server/UI changes require scoped TDD and real adapter acceptance.

## Quality gate ownership and enforcement

| Area | Current enforcement | Maintenance and acceptance |
| --- | --- | --- |
| Both Rust packages | Workspace lint inheritance; rustfmt, cargo check, Clippy `-D warnings`, cognitive complexity 15, tests/build/version smoke through `scripts/verify.sh` | Preserve checks for every new crate and relevant feature/target profile |
| Rust Clean Architecture | Layer crates and a tested dependency-graph checker; isolated forbidden-edge fixtures in the build gate | Preserve the checker, verify actual architectural responsibilities and full-feature/client-only graphs as [architecture](architecture.md#executable-dependency-rules) specifies |
| Vue/TypeScript | Strict type/SFC checks, Biome, FSD, tests and production build in the integrated gate | Maintain and extend relevant UI acceptance under [frontend](frontend.md) |
| HTTP/OpenAPI | Server-owned deterministic OpenAPI export, generated TypeScript types and drift checks | Maintain changed and new public routes with contract tests under [HTTP API](http-api.md) |

The tracked pre-push hook is the local publication boundary. CI independently runs the common gate on every Nightly push to `main` and on applicable pull requests. Markdown-only pull requests skip the direct Release checks workflow, but Markdown-only pushes to `main` still run Nightly. A normal push must fail on any required format/lint/type/architecture/test/build/contract error; do not add `continue-on-error`, `|| true`, blanket lint suppressions or a successful early exit that skips an expected package/tool. Maintain pinned tools and fail-closed enforcement for both Rust and frontend.

Dependency and FSD checks enforce observable edges/imports; they do not prove responsibilities or business semantics by themselves. Review boundaries in addition to running the checks. Prove cognitive-complexity and dependency enforcement with isolated failing fixtures during the corresponding bootstrap, not by repeatedly breaking and retesting the whole product.

A contract-derived development fixture must be labelled and cannot establish live API/device behavior. Acceptance must cover the owner-approved [native MCP surface](mcp-compatibility.md): eleven operational tools plus read-only account-scoped diagnostics. Historical reference inventories are not compatibility requirements. Include independent consumers, stateless consumer identity, explicit wait-versus-exit and new invocation-versus-retransmission cases when affected. Shared build/contract changes have one assigned owner; independent reviewers accept the exact integrated artifact using the original goal/chat, not only an author's report.

## Code contracts

- Use typed domain/application models and explicit error enums; validate untrusted input at adapters.
- Domain code does not import transport, SDK, persistence, or OS execution implementations.
- Keep dependencies minimal and scoped to the owning crate; no server dependency through a shared client crate.
- Keep functions focused; split mixed responsibilities and long control flows rather than hiding them behind a generic dispatcher. Add measurable complexity checks when substantive logic arrives.
- Unsafe Rust is forbidden by default. Any OS integration requiring it needs a narrowly isolated, reviewed exception with documented safety invariants.
- Production `unwrap`/`expect` is denied. Handle external failures explicitly and preserve useful error context.
- Do not log credentials or raw content by default. Examples use placeholders, not a particular node/domain/provider.

## Functional acceptance criteria

The core workflow must enroll an approved Windows and Linux client, list it through MCP, execute a terminal command, interact with/read/terminate multiple explicitly identified terminal sessions, transfer a file in each direction by `transfer_uuid`, and reach a device-local **loopback** HTTP/MCP server through `proxy_session_uuid` **only when the device client is launched with the explicit opt-in proxy flag**. Run the primary path against **persistent control WSS + lazy multiplexed auxiliary WSS**, and check control-only behavior when no data demand exists. The existing gRPC adapter retains separate compatibility checks for currently supported functions; gRPC file/proxy feature parity is deferred. Include simultaneous transfers, proxy requests, HTTP/SSE, loss of either WSS, 10-second transfer stalls, five-minute proxy idle shutdown, late generations and revocation as [data-channel.md](data-channel.md) defines.

Include rejected/unapproved/revoked devices, denied users, ordinary per-device caller authorization across a shared access context, missing/wrong session IDs, disconnect/reconnect, duplicate commands, indeterminate post-crash outcomes, process exit and reaping, output gaps/backpressure, corrupt/out-of-order chunks, traversal/symlink paths, transfer expiry, proxy-off refusal even when the server sends a request, proxy-on loopback-only routing, denied remote/LAN destinations, and MCP POST/SSE compatibility. Verify that GUI capabilities remain unavailable unless explicitly built and enabled.

Verify mandatory OpenTelemetry with a real OTLP receiver: correlated server/device traces, metrics, log records, redaction, bounded collector-failure behavior, and shutdown flushing. Verify OIDC without provider-admin credentials; test enabled provisioning adapters independently with their advertised capabilities and scoped service credentials. These criteria require actual scoped evidence; track remaining acceptance in [Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10) and independent review in [Issue #9](https://github.com/KobaProduction/remote-device-commander/issues/9).

The initial work is terminal/files, startup-optional HTTP proxy, enrollment, and interoperability. Desktop automation and expansion of the operator panel are optional future work requiring an explicit owner scope decision. Architecture documents describe requirements, not promises that these features are already implemented.

## Reference material

- [Reference projects and implementation decision](references.md): source links, reuse candidates, limitations, and the decision to implement our own Rust product.
- [Reference MCP tool implementation](https://github.com/wonderwhy-er/DesktopCommanderMCP): historical tool schemas and observable behavior; do not inherit its cloud architecture or require vendor parity. The native RDC contract is authoritative.
- [gRPC concepts](https://grpc.io/docs/what-is-grpc/core-concepts/).
- [Rust target support](https://doc.rust-lang.org/rustc/platform-support.html).
- [OpenIPC toolchains](https://github.com/OpenIPC/toolchains).
- [libcurl WebSocket API](https://curl.se/libcurl/c/libcurl-ws.html).
- [MCP authorization (2026-07-28)](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization): verify the selected MCP client/SDK revision and migration requirements before implementation; older versions are not automatically supported.
