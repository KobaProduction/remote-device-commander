# Development

## Foundation status

The workspace contains two bootstrap binaries whose only successful invocation is `--version`, plus the generated `rdc-protocol-wire` library and focused structural wire-contract tests. Other binary invocations report not implemented. No remote listeners, service domain/use cases, authentication or OS adapters exist yet; wire tests prove structural contract behavior, not a working remote-control runtime.

This deliberately keeps the initial foundation small. Add domain/application crates and their dependency boundaries before implementing execution, registry, or access logic. Add shared generated contracts only with the first real Protobuf schema. Implement adapters against application-owned Rust traits rather than duplicating use cases per transport.

Follow the [stack decision](stack.md) when adding dependencies. It records independently reviewed library choices, default SQLite and optional PostgreSQL, schema ownership, and tooling. These choices do not mean dependencies have already been added or integration-tested. Add the compatible versions and minimal features to the owning crates with the first real implementation, then commit the resulting lockfile. Reference application dependency lists are not templates for our manifests.

## Serena and complexity guardrails

The project-specific [AGENTS rule](../AGENTS.md#mandatory-serena-development-gate) requires a working dedicated Serena MCP project and Rust language server for every source edit/refactor. Any missing LSP or broken semantic edit is a **development blocker**, not an invitation to use a terminal editor. Only the project owner can explicitly authorize a task-specific exception.

Clippy's workspace lint `cognitive_complexity` is **denied**, with `cognitive-complexity-threshold = 15` in the repository's [`clippy.toml`](../clippy.toml). This is cognitive-complexity scoring, not a literal limit of 15 statements. Use smaller functions and focused application/domain boundaries rather than suppressing the lint. Rust type checking is performed by `cargo check --workspace --all-targets --locked` and the build. The common `scripts/verify.sh` is the source of truth for the full hook/CI gate.

## Local agent handoff and checkout bootstrap

Use the **checked-in repository as the canonical handoff**, not previous chat
history or a copied assistant prompt. The agent's startup entry is
[AGENTS.md](../AGENTS.md); read it completely, then route to the selected
AI Agent Workflow skills, project contracts and [architecture Issue #2](https://github.com/KobaProduction/remote-device-commander/issues/2)
only as needed. Issue #2 is still **design/open**: existing protocol, security
and entity documents are requirements/proposals, **not** deployed behavior or
approval to implement broad scaffolding. The only working binaries currently
are version-printing Rust bootstraps.

For **each new checkout**, not just this shared Server workspace:

1. Clone/fetch the private repository with the operator-authorized Git identity,
   work on `main` only where repository permissions allow, inspect
   `git status --short --branch`, `git rev-parse HEAD` and
   `git fetch origin main` before assuming the checkout is current.
   Preserve any local changes rather than overwriting them.
2. Install the Rust version pinned by [`rust-toolchain.toml`](../rust-toolchain.toml)
   through the local approved toolchain manager. Ensure `rustfmt`, `clippy`
   and `rust-analyzer` are available **to the Serena process**; a tool
   installed on a different machine/container is not evidence that it is
   accessible. Confirm `rustc --version` and `rust-analyzer --version`.
3. Reuse the configured `remote_device_commander` MCP connection for this exact
   **checkout path**. Inspect the actual exposed surface: a registration wrapper
   may provide `register_project(project_id="remote_device_commander",
   folder="<absolute path visible to Serena>")`; native Serena instead uses
   project/path selection such as `activate_project` or an existing startup
   selection. Do not call a nonexistent wrapper method. The native name in
   [`.serena/project.yml`](../.serena/project.yml) is currently
   `remote-device-commander`; it is distinct from the MCP connection/wrapper ID.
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
   normal `git push`. CI independently executes the gate on Linux and
   Windows for source/configuration changes, not Markdown-only edits.
   Local hooks are not automatically installed by `git clone` and
   cannot prevent bypass via API mutation; do not disable them.
6. The quality gate enforces `cargo fmt --check`, `cargo check`,
   Clippy with warnings as errors and
   `cognitive-complexity-threshold = 15`, `cargo test`, `cargo build`
   and both executable version smoke checks. Rust provides static type
   checking; the Rust services need no separate dynamic type checker.
   The future Vue frontend requires its own TypeScript/SFC type checks;
   those are not part of the current Rust-only script.
   Credentials and machine-specific Serena state must never be committed.

No external identity provider, existing server deployment, privileged shell,
or local-login application is automatically configured by checking out this
repository. Actual service/runtime acceptance remains future work. This
handoff documents **how the agent prepares its own checkout**; it does not
claim that every laptop already has working Serena and Rust toolchains.

## Local checks

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
```

The pinned toolchain and committed Cargo.lock make the build reproducible at the Rust dependency level. CI runs these checks and executable version smoke checks on Windows and Linux for source/tooling changes; Markdown-only changes do not trigger CI. GitHub Actions is a build verification service, not part of the RDC runtime or remote command execution. A passing bootstrap build proves no terminal/network behavior; the empty behavioral test suite is not functional acceptance.

During development, run checks for the affected package/behavior and batch related changes. Run the final workspace suite once before publication. Avoid repeated full-system runs without new evidence or changes.

## Test-driven development

New behavior in the Rust client, Rust server and Vue frontend follows **red -> green -> refactor**. This is the owner's selected development method, starting with the first functional slice; it does not authorize broad implementation before the architecture gate.

1. Define one observable behavior, its boundary and success/failure examples. Write the smallest meaningful test and run it to confirm failure for the intended missing behavior, not a broken environment or unrelated compile error. For a new Rust API, a necessary compile failure can precede a minimal stub; then demonstrate a failing behavioral assertion before completing the implementation.
2. Implement only enough to pass that test. Prefer application-owned in-memory/fake ports for deterministic use-case tests; do not mock every internal call or add production abstractions solely for a mock.
3. Refactor while the affected tests stay green. Check relevant type/lint/architecture constraints in batches, then move to the next behavior. Capture the red failure and green outcome in the task handoff without committing deliberately broken code or creating execution-log documents.

Rust domain/application tests exercise invariants and use cases through typed ports. Adapter tests prove OS, protocol, storage and HTTP behavior at their actual boundary. Run the same device behavioral contracts against gRPC and WSS when implemented. Frontend tests use Vitest/Vue Test Utils and Pinia test helpers for observable component/store/adapter behavior; Playwright covers selected real browser flows. Add a regression test before fixing a behavioral bug. Documentation-only edits and purely mechanical changes do not need artificial tests.

Focused red/green checks cover the changed package, test or UI slice; batch related changes. Run one final complete relevant gate before commit/publication or handing off changes. Acceptance includes denied/error/reconnect cases, not just success or snapshot counts. The first wire-contract behavior tests now have captured failing-assertion and passing evidence; the original version-only binary bootstrap was not retroactively made test-driven. Functional client/server/UI behavior still needs its own TDD and real adapter acceptance.

## Quality gate ownership and enforcement

| Area | Current enforcement | Required extension with first implementation |
| --- | --- | --- |
| Both Rust packages | Workspace lint inheritance; rustfmt, cargo check, Clippy `-D warnings`, cognitive complexity 15, tests/build/version smoke through `scripts/verify.sh` | Preserve checks for every new crate and relevant feature/target profile |
| Rust Clean Architecture | Dependency direction documented; two bootstrap binaries only | Separate layer crates plus dependency-graph checks and forbidden-edge fixtures, as [architecture](architecture.md#executable-dependency-rules) specifies |
| Vue/TypeScript | No frontend package or tooling yet | Strict Biome, SFC/tooling type checks, complexity 15, FSD checks, behavior tests and production build as [frontend](frontend.md) specifies |
| HTTP/OpenAPI | No HTTP routes, exporter or generated artifacts yet | Schema/handler contract tests, deterministic export/type generation and drift failure as [HTTP API](http-api.md) specifies |

The tracked pre-push hook is the local publication boundary; CI independently runs the same common gate on Windows and Linux for source/configuration changes. Pure Markdown changes currently skip CI. A normal push must fail on any required format/lint/type/architecture/test/build/contract error; do not add `continue-on-error`, `|| true`, blanket lint suppressions or a successful early exit that skips an expected package/tool. Before the first frontend sources land, extend `scripts/verify.sh` and CI together, provision pinned build tooling and test that intentionally failing frontend and Rust checks block the hook. A Rust-only gate must never be presented as validation of a future frontend.

Dependency and FSD checks enforce observable edges/imports; they do not prove responsibilities or business semantics by themselves. Review boundaries in addition to running the checks. Prove cognitive-complexity and dependency enforcement with isolated failing fixtures during the corresponding bootstrap, not by repeatedly breaking and retesting the whole product.

The first meaningful foundation must exercise a real invariant/use case through typed ports, deterministic schema/wire generation and an actual minimal frontend build. A contract-derived development fixture must be labelled and cannot establish live API/device behavior. Reference acceptance must account for [all observed MCP tools](mcp-compatibility.md), their separate evidence profiles and explicit missing schema/result capture; the inventory is not a passing compatibility suite. Include independent consumers sharing one service principal, stateless consumer identity, legacy wait-versus-exit and new invocation-versus-retransmission cases when those adapters arrive. Root build/contract changes have one assigned owner; future reviewers accept the exact integrated artifact using the original goal/chat, not only an author's report.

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
