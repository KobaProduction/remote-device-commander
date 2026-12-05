# Remote Device Commander MCP

Remote terminal, file transfer and device-local HTTP proxy for AI agents across Windows, Linux, and embedded Linux devices.

**Status: partial functional runtime, not a deployable complete product.** Isolated tests verify authenticated legacy gRPC terminal execution, P-256 signed-key control/data WSS behind a synthetic TLS-terminating proxy, binary upload/download, bounded multiplexing of file and loopback HTTP streams, late transfer admission and addressable cancellation. These fixtures do **not** establish a complete real-device Windows/Linux deployment. The server now has an authorized device-loopback HTTP Gateway with per-stream credit-backed streaming responses tested through isolated HTTP and data-channel fixtures. An official `rmcp` SDK client using MCP 2026-07-28 has now completed a full **local Linux binary** route through the authenticated Gateway, a separately enrolled RDC Client, and both signed-key control/data WSS connections behind a synthetic HTTPS edge to a local MCP server. Reproducible SQLite/P-256 and SSE tests use generated credentials and random loopback ports; see [live E2E test](scripts/test-live-wss-e2e.py). A physical Windows signed-key WSS pilot, browser OIDC sign-in and public MCP OAuth with ChatGPT DCR have passed deployed acceptance. The authenticated MCP device inventory call succeeded; full physical-device execution through public MCP, self-service pairing, privileged browser administration and release/security acceptance remain open. Track current deployment evidence in [Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10).

The intended Rust device client will open an outbound connection to a self-hosted Rust server. The server exposes MCP tools through its independently authenticated local API. No Briareus connection is required for the autonomous MVP; later integration is optional.

**Frontend:** the operator web application uses Vue 3, strict TypeScript, Feature-Sliced Design, shadcn-vue and Pinia with selective persistence. Its typed HTTP client is generated from the server's OpenAPI contract. The current UI is an initial device-inventory implementation, **not** completed authenticated browser management. See [frontend architecture](docs/frontend.md) and [HTTP API ownership](docs/http-api.md).

**Implementation decision:** build our own Rust implementation, using Remote Desktop Commander as the reference for familiar MCP tools and behavior. Prefer Rust for the client, server, protocol, CLI, and adapters; reuse suitable libraries behind explicit interfaces. The [reference projects and research notes](docs/references.md) explain what to study and where the alternatives differ from our requirements.

## Connect an MCP client

Use the following metadata for a custom MCP plugin or app. Remote Device
Commander is independent of Briareus and uses its own device-access policy.

| Field | Value |
| --- | --- |
| Name | Remote Device Commander |
| Description | Securely manage authorized remote devices through MCP. Execute terminal commands, manage terminal sessions, transfer files, and access explicitly enabled device-local HTTP and MCP services. |
| Transport | Streamable HTTP over HTTPS |
| Authentication | OAuth with the configured identity provider; individual human account |
| MCP endpoint (hosted instance) | https://remote-device-commander.koba-nexus.ru/mcp |
| Icon (hosted instance) | https://remote-device-commander.koba-nexus.ru/logo.png |

The hosted instance addresses above are connection information, not runtime
defaults. For a self-hosted installation, use its own verified HTTPS origin
with the same `/mcp` and `/logo.png` paths. The [PNG icon](services/frontend/public/logo.png)
is 256 × 256 pixels and 4,263 bytes, within the connector's 10 KB limit.
The [original SVG](services/frontend/public/logo.svg) is the website brand
asset and the source of the PNG. White terminal marks remain opaque on the
graphite hexagon in both light and dark themes.

**Availability:** public MCP OAuth with ChatGPT dynamic client registration
and an authenticated device inventory call have passed hosted acceptance.
Self-service device pairing and physical-device operations through public MCP
remain open. Browser OIDC sign-in and the independent derived local API Bearer
credential are not substitutes for MCP OAuth. Follow the
[implementation and live-acceptance status in Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10).

Connect the hosted instance as follows:

1. In ChatGPT, open Plugins, choose the option to add a custom MCP server,
   and enter the name, description, HTTPS MCP endpoint and icon (if offered).
   In the legacy interface, use the custom app creation screen.
2. Select OAuth and leave OAuth Client ID and Client Secret empty. ChatGPT
   discovers the external issuer and required scopes, registers its own public
   client dynamically, and uses Authorization Code + PKCE S256 and refresh.
   No manually preregistered MCP client is needed. If a previously created
   connector continues to request outdated scopes after discovery changes,
   remove its definition and create a fresh connector; reconnecting alone
   did not update the stored scopes during hosted acceptance.
   Sign in as the same human account that owns or has access to the intended
   RDC devices. The operator configures the independent RDC project audience
   and protected machine JWT credential as described in
   [deployment settings](deploy/README.md#external-oidc-sign-in).
3. Review the discovered tools and their permissions. Confirm the connection,
   then use the device inventory tool to check that only your authorized
   devices are visible. Test a harmless operation on a device you control.

Do not choose unauthenticated access or enter the server encryption key,
browser session cookie, ID token, derived local API credential or a provider
administration credential into the plugin settings. Device pairing and
per-device grants are separate from sign-in; a successful login alone does not
grant access to existing devices. Device-local HTTP/MCP proxying also requires
explicit enablement on the device.

See [ChatGPT connection instructions](https://help.openai.com/en/articles/12584461-connecting-custom-mcp-servers-in-chatgpt)
and the [RDC security contract](docs/security.md).

## First release scope

- Native MCP terminal sessions use explicit `device_id` and full UUID `sid`: launch, input, cursor/tail output, list and terminate. The local client supervises process reaping, expires idle sessions after 15 minutes, and retains bounded completed output for up to five minutes. See the [native terminal contract](docs/protocol.md#mcp-terminal-surface) for migration from the old JSON field names, limits and platform constraints.
- File upload/download identified by `transfer_uuid`, in bounded resumable chunks; server-managed data pumping over lazy binary auxiliary WSS, with Base64 only as an MCP JSON compatibility fallback. See [on-demand auxiliary channel](docs/data-channel.md).
- Device-local HTTP/MCP reverse proxy over lazy auxiliary WSS, **disabled by default**. `rdc-client --enable-http-proxy` is supported for WSS clients built with the HTTP proxy feature; when enabled, `proxy_session_uuid` identifies a device-local route. A bounded autonomous local-API-authenticated Gateway accepts MCP on `/devices/{device_uuid}/{port}/mcp` and ordinary HTTP on `/devices/{device_uuid}/{port}/http/{path...}`. Callers can explicitly provide independent Basic/Bearer credentials for a local target; persistent secret profiles, third-party OAuth login and full MCP host interoperability remain unfinished. SSE response streaming has bounded byte credit and stream-scoped cancellation; two simultaneous HTTP streams have been verified over a real local Data WSS, but physically remote device acceptance remains open.
- Primary **two-WSS** device transport: persistent control and lazy multiplexed data channels with Protobuf; Coolify terminates external TLS and each socket requires a fresh P-256 device-key signature bound to its registered fingerprint. Optional legacy gRPC retains separate mTLS configuration and is not part of the minimal deployment.
- Device enrollment, approval, normal per-device access, optional shared `AccessSession` as a management context (not a new role/permission layer), and revocation; `DeviceGroup` excluded from MVP.
- Autonomous MVP: one protected `RDC_ENCRYPTION_KEY` root for independently derived metadata-encryption and local API credentials. Briareus integration remains optional. Public MCP OAuth with ChatGPT DCR and an authenticated inventory call has passed hosted acceptance; physical-device operations remain pending. Browser OIDC/BFF retains the existing public issuer/client ID settings (`OIDC_ISSUER_URL`, `OIDC_CLIENT_ID`). MCP supports an independent confidential API application key with JWT authentication for introspection; privileged UI administration remains unfinished.
- Required OpenTelemetry traces, metrics, and logs with configurable OTLP export and cross-process correlation.

Later desktop builds may add screenshots, input, and clipboard. These capabilities require explicit operator enablement and are excluded from the minimal build.

## Repository

```text
services/client/    Independent Rust device workspace; source layers in src/
services/server/    Independent Rust control/MCP workspace; source layers in src/
services/frontend/  Vue operator service with Bun, Nginx and its own lockfile
shared/protocol/    Versioned Protobuf protocol shared by server and client
deploy/             Generic and Coolify Docker Compose orchestration only
tools/              Cross-service build policy checker
docs/               Product architecture, contracts, security and development
```

Client and server use separate domain/application/adapters/runtime ownership. The executable entry points compose implemented adapters and use cases; check current source and tests for supported behavior rather than inferring it from this overview.

## Documentation

- [Conceptual entities and colored ER diagrams (design proposal)](docs/system-model.md)
- [HTTP reverse proxy to local services / MCP (design proposal)](docs/http-proxy.md)
- [Lazy auxiliary WSS, file/proxy multiplexing and timeout contract](docs/data-channel.md)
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

**Serena MCP is mandatory for all source-code development and refactoring.** Reuse the dedicated `remote-device-commander` MCP connection for the actual checkout, using native project/path selection or wrapper registration as exposed; [`.serena/project.yml`](.serena/project.yml) owns its native project configuration. Require a working Rust LSP before editing. Without Serena, code work is blocked unless the owner explicitly approves a task-specific exception. See [AGENTS.md](AGENTS.md#mandatory-serena-development-gate).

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

## Rust build disk usage

Each Rust service workspace uses compact Cargo **development and test** profiles by
default: line-table debug information for project crates, none for external
dependencies, and no accumulating incremental compilation cache. Full debug
symbols and incremental compilation are available as an explicit opt-in; see
[build tooling](docs/build-tooling.md#disk-conscious-rust-compilation).
`CARGO_BUILD_JOBS=1 ./scripts/verify.sh` is appropriate for a memory-limited
host. The integrated `scripts/verify.sh` shares the root `target/` across workspaces; direct
service builds normally create service-local `target/` unless `CARGO_TARGET_DIR` is set. The gate smoke-tests existing binaries rather than recompiling them with separate `cargo run -p` commands; verification does **not** automatically run `cargo clean` or delete other agents' artifacts.

## Build the foundation

Install Rust through rustup. The server and client pin their toolchains independently in `services/server/rust-toolchain.toml` and `services/client/rust-toolchain.toml`.

```sh
(cd services/server && cargo build --workspace --locked)
(cd services/client && cargo build --workspace --locked)
(cd services/server && cargo run --locked -p rdc-server -- --version)
(cd services/client && cargo run --locked -p rdc-client -- --version)
```

The current binaries include authenticated device connection, enrollment, limited terminal/MCP usage and an isolated, P-256 proof-authenticated auxiliary WSS data path for file and opt-in loopback HTTP operations. Running these binaries requires explicit configuration and valid device authorization; build/version smoke checks alone do **not** establish end-to-end deployment or the unfinished public HTTP/MCP gateway.

## Run or package the native client

Run the client from PATH, or run the downloaded executable directly:

```sh
rdc-client --help
rdc-client --info
./rdc-client --portable
```

On Windows use `rdc-client.exe --portable`. With no profile, an interactive
terminal prompts for the chosen server HTTPS origin. For unattended initial
setup, specify `--server https://your-rdc-server` explicitly. The client
creates its own random UUID, P-256 key, signed public enrollment request
and local profile. No OpenSSL or UUID-generating command is required.
A later launch reuses the saved identity. `--data-dir PATH` selects an explicit
profile, instead of the default per-user or portable directory.

**First-run enrollment:** open the HTTPS link printed by the client, sign in
to your account, and confirm using the independently displayed one-time code.
The request expires after ten minutes. The client waits for approval and
connects automatically; subsequent starts reuse the saved identity. The
portable profile is stored as one private `rdc-data/device.json` beside the
executable. It contains the versioned server/UUID, Base64-encoded protected
key and signed public request, and optional explicit file root. The empty
`runtime.lock` is only an OS synchronization file. `--init` prepares or
checks the profile without connecting. Terminal working directory and the
default file-transfer root are the launch directory; `--file-root PATH`
selects another existing transfer root. Existing native profiles migrate
without replacing identity or deleting user files. Linux system services use the same canonical JSON profile and can migrate
the old external service configuration on an explicit restart. Installed Linux
services run as root with the host's available OS privileges and `/` as the
transfer root; portable launches inherit the launching user's privileges.
Foreground
pairing is required before starting a new service. The console reports
generation or reuse, paths,
the selected server, registration and connection outcomes.

The Devices page provides Add device instructions, pairing confirmation and
Remove device. Removal only unlinks the signed-in account; `--pair` on the
same device can restore its self-removed grant with a fresh browser confirmation.
It cannot override an administrator's revocation. Never copy a private key or
account token to the server. Existing operator-provisioned profiles remain
supported. Self-service pairing has local acceptance; deployed browser and
native Windows acceptance remain release gates.

The privileged server operator can temporarily disable a device with
`rdc-server suspend-device --device-uuid UUID` and re-enable it with
`rdc-server resume-device --device-uuid UUID`. These preserve identity and
account grants and require a fresh authenticated route after resume. The
Devices page reports the suspended state. Permanent `revoke-device` is not
reversible. Ordinary account grants do not authorize these global changes.

Local management uses the same profile selector as startup.
`--status` inspects the native profile and OS runtime lock without connecting
or creating a profile. Stop the client (or stop its OS service) before
`--logout`: it persists a local connection pause without deleting identity,
files or server-side account grants. `--resume` clears the pause; it does not
start the client. A normal paused launch exits without connecting, while
`--once` and `--pair` fail. To revoke account access use the server's Devices
page instead. These commands do not change externally provisioned keys.

`--info` is read-only and returns locally detected OS, hostname, CPU,
memory and executable build information as JSON without creating a profile
or connecting to a server. Installation and OS service registration remain
the responsibility of external packages. See the [startup and external packaging contract](docs/platforms.md#native-client-startup-and-packaging).

The manually dispatched **Client release candidates** workflow builds the
target matrix and checks the package payloads and native installer paths.
Candidate workflow artifacts are not public releases or a guarantee of
support on an untested device. See the platform contract for the currently
verified scope and remaining release gates.

## License

[MIT](LICENSE), copyright Arthur Koba.
