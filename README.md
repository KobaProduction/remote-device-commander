# Remote Device Commander MCP

Remote terminal, file transfer and device-local HTTP proxy for AI agents across Windows, Linux, and embedded Linux devices.

RDC is an independent, self-hosted Rust device/server implementation with a Vue 3/strict TypeScript cabinet (FSD, shadcn-vue, Pinia). The device opens outbound connections to the server; public MCP and the cabinet authenticate users through ZITADEL and enforce the same account-scoped device grants. No Briareus runtime dependency is required. The hosted development instance is operational; release readiness, platform evidence and remaining work are tracked in [Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10) and independent acceptance in [Issue #9](https://github.com/KobaProduction/remote-device-commander/issues/9).

**Implementation decision:** build our own Rust console-first connector. Remote Desktop Commander is a historical UX reference, not a tool-parity target. Keep the native MCP surface small; operations already available through a shell do not get duplicate MCP tools. Prefer Rust for the client, server, protocol, CLI, and adapters; reuse suitable libraries behind explicit interfaces. The [reference projects and research notes](docs/references.md) explain what to study and where the alternatives differ from our requirements.

## Connect an MCP client

Use the following metadata for a custom MCP plugin or app. Remote Device
Commander is independent of Briareus and uses its own device-access policy.

| Field | Value |
| --- | --- |
| Name | Remote Device Commander |
| Description | Securely manage authorized remote devices through MCP. Execute terminal commands, manage terminal sessions, transfer files, and access explicitly enabled device-local HTTP and MCP services. |
| Transport | Streamable HTTP over HTTPS |
| Authentication | OAuth with the configured identity provider; individual human account |
| MCP endpoint (hosted instance) | https://remote-device-commander.koba.nexus/mcp |
| Icon (hosted instance) | https://remote-device-commander.koba.nexus/logo.png |

The hosted instance addresses above are connection information, not runtime
defaults. For a self-hosted installation, use its own verified HTTPS origin
with the same `/mcp` and `/logo.png` paths. The [PNG icon](services/frontend/public/logo.png)
is 256 × 256 pixels and 4,263 bytes, within the connector's 10 KB limit.
The [original SVG](services/frontend/public/logo.svg) is the website brand
asset and the source of the PNG. White terminal marks remain opaque on the
graphite hexagon in both light and dark themes.

Browser OIDC and public MCP OAuth are separate from the independent derived local API Bearer credential. Device pairing and explicit grants are required for device access; login alone does not grant access. See [Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10) for current live-acceptance evidence.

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

## Product scope

- Console-first: use native shell commands for file editing, search, OS process management and system administration; no duplicate MCP tools or remote configuration API. Native terminal sessions use explicit `device_id` and full UUID `sid`, with launch, input, cursor/tail output, list and terminate. The [protocol contract](docs/protocol.md#mcp-terminal-surface) owns limits and lifecycle.
- File upload/download uses `transfer_uuid`, bounded resumable chunks and lazy binary Data WSS; Base64 is an MCP JSON boundary fallback. See [data channel](docs/data-channel.md).
- Device-local HTTP/MCP proxy is disabled by default and explicitly enabled by `--enable-http-proxy` on supported builds. Only literal loopback targets are permitted; `proxy_session_uuid` is separate from terminal and transfer IDs. The local-API-authenticated Gateway supports HTTP/MCP and credit-backed SSE; target credentials are distinct from RDC credentials. See [HTTP proxy](docs/http-proxy.md).
- Primary transport is persistent Control WSS plus lazy Data WSS, versioned Protobuf and P-256 device proof. Coolify terminates external TLS. Optional legacy gRPC is not required for the minimal deployment.
- Browser BFF/OIDC and public MCP OAuth resolve a verified issuer/subject; self-service pairing and explicit grants authorize devices. Account unlink, local pause/resume, privileged device suspension and permanent revocation have distinct semantics. The cabinet exposes account-scoped activity summaries. See [security](docs/security.md) and [HTTP API](docs/http-api.md).
- `get_usage_stats` reads the authenticated account's retained MCP response counts, errors and latency by tool, optionally for one device. The existing cabinet retains detailed redacted activity; no separate history tool or billing quotas. See [diagnostics contract](docs/mcp-compatibility.md#diagnostics).
- SQLite persists registry, grants and activity. `RDC_ENCRYPTION_KEY` is the autonomous metadata-encryption/local-API derivation root; hosted OIDC uses an independent project audience and machine Private Key JWT for introspection. OpenTelemetry traces, metrics and logs use configurable OTLP export.

Desktop screenshots/input/clipboard are outside the minimal build and require explicit operator enablement if added. Unfinished scope and verified platform coverage belong in [Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10).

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
- [Console-first MCP scope, diagnostics and historical reference evidence](docs/mcp-compatibility.md)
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

New behavior in the Rust client, server and frontend follows [test-driven development](docs/development.md#test-driven-development): demonstrate a failing behavior test, implement the smallest passing change, then refactor. The integrated gate covers Rust, frontend, generated API contracts and architecture boundaries; see [development](docs/development.md) and the tracked verification script.

Enable the tracked, fail-closed Git pre-push hook in every new checkout:

```sh
git config --local core.hooksPath .githooks
./scripts/verify.sh
```

The hook and CI use the same script; Git hooks are not automatically enabled
by simply cloning the repository. GitHub Actions runs the Nightly workflow on every push to main; the direct Release checks workflow ignores Markdown-only pull requests. It checks formatting, Clippy,
tests, build and bootstrap version commands; it neither launches RDC on a device
nor performs remote operations.

## Rust build disk usage

Each Rust service workspace uses compact Cargo **development and test** profiles by
default: line-table debug information for project crates, none for external
dependencies, and no accumulating incremental compilation cache. Full debug
symbols and incremental compilation are available as an explicit opt-in; see
[build tooling](docs/build-tooling.md#disk-conscious-rust-compilation).
`CARGO_BUILD_JOBS=1 ./scripts/verify.sh` is appropriate for a memory-limited
host. The integrated `scripts/verify.sh` and direct service builds respect native Cargo target and build directory resolution, including explicit caller overrides and host-managed caches. The gate smoke-tests existing binaries rather than recompiling them with separate `cargo run -p` commands; verification does **not** automatically run `cargo clean` or delete other agents' artifacts.

## Build the foundation

Install Rust through rustup. The server and client pin their toolchains independently in `services/server/rust-toolchain.toml` and `services/client/rust-toolchain.toml`.

```sh
(cd services/server && cargo build --workspace --locked)
(cd services/client && cargo build --workspace --locked)
(cd services/server && cargo run --locked -p rdc-server -- --version)
(cd services/client && cargo run --locked -p rdc-client -- --version)
```

Running the binaries requires explicit configuration and valid device authorization. Build/version smoke checks alone do not establish end-to-end behavior; see [Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10) for deployment and live acceptance evidence.

## Run or package the native client

For the hosted development instance, connect from Linux with one command:

```sh
curl -fL --progress-bar --connect-timeout 15 --max-time 60 https://remote-device-commander.koba.nexus/scripts/connect.sh | sh
```

Alternatively fetch the identical launcher directly from GitHub main,
without downloading it from the RDC server:

```sh
curl -fL --progress-bar --connect-timeout 15 --max-time 60 https://raw.githubusercontent.com/KobaProduction/remote-device-commander/main/services/frontend/public/scripts/connect.sh | sh -s -- --server https://remote-device-commander.koba.nexus
```

Append `--nightly` for development builds and/or `--install` for package
installation (with `sudo sh`). The source of the launcher does not select
the release channel. Both sources use GitHub Releases for client assets.
The GitHub main launcher is mutable source, not a version-pinned release
artifact. The Devices cabinet can generate either command with the selected
channel, mode and server address. The GitHub alternative does not bypass the
need for a working HTTPS/WSS connection to the chosen RDC server.

The default is **Stable + Portable**. Select the development channel or
system installation independently:

| Linux launcher arguments | Release channel | Mode |
| --- | --- | --- |
| none | Stable | Temporary Portable |
| `--nightly` | Nightly | Temporary Portable |
| `--install` | Stable | Native package installation |
| `--nightly --install` | Nightly | Native package installation |

Use `sh -s -- --nightly` instead of `sh` to explicitly select development
builds. Missing Stable never falls back to Nightly.
The launcher selects x86-64, ARM64 or ARMv7 hard-float, downloads the chosen
release over HTTPS and verifies the selected asset against SHA-256.
Portable runs native self-check before starting a one-session connection in
a private directory under `${TMPDIR:-/tmp}`. Each launch creates a new
identity. No installation, sudo or automatic approval occurs. Confirm the
device by opening the printed private link in your signed-in browser and clicking Confirm. Disconnect retires the
device; normal exit and handled signals clean the temporary files. SIGKILL
cannot run local cleanup.

For permanent access, run the launcher through `sudo sh -s -- --install`
(or `sudo sh -s -- --nightly --install`). It installs the verified native
package through the available Linux package manager, preserves existing
identity and prints the explicit pairing and service startup instructions.
It never starts the service or enrolls a device automatically. Alpine requires
the already trusted release signing key. Use `--server https://your-rdc-server`
with either mode to select a self-hosted instance; the generic binary has no
baked-in server origin.

[Stable downloads](https://remote-device-commander.koba.nexus/downloads) and
[Nightly downloads](https://remote-device-commander.koba.nexus/downloads/nightly)
contain portable executables and native packages for Linux and Windows.
Windows users select the matching x64/ARM64 EXE or MSI and run the portable
EXE with `--portable --server https://remote-device-commander.koba.nexus`.
Nightly is for development/testing, not a stable-release support claim.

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

**First-run enrollment:** open the private HTTPS link printed by the client
or enter its one-time verification code in Add device in the signed-in cabinet.
Review the device and click Confirm device. The link carries the credential
in a URL fragment, not an HTTP query; manual lookup sends it only in an
authenticated, CSRF-protected POST body. Do not share either credential.
The request expires after ten minutes. The client waits for approval and
connects automatically; subsequent starts reuse the saved identity.

**Console:** the default view shows per-control-connection counts of received
calls, locally handled results, queued replies, replies written to WSS,
server-processed replies and
failed results. The server count arrives in heartbeats; older servers show
`unknown`. These are control protocol frames, not MCP request totals or OS
exit statuses. Pass `--verbose` to the client (or portable launcher) for bounded
local command and terminal output with blank-line separation. Verbose output
may contain sensitive text; do not enable it in shared logs. Colors are
terminal-only and respect `NO_COLOR`.

The portable profile is stored as one private `rdc-data/device.json` beside the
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

The Devices page provides Add device instructions, manual code lookup, pairing
confirmation and Remove device. A device has at most one active account grant;
multiple agents of that account can use it. Removal releases the device for a
fresh `--pair` with any signed-in account, preserving UUID, key and local files.
Stop a running client/service before invoking explicit pairing with its existing
profile. Normal reconnect cannot change the account. Administrative revocation
does not release access for self-service pairing. Never copy a private key or
account token to the server. Existing operator-provisioned profiles remain
supported. See [Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10) for current platform and account-flow acceptance.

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

Each push to main starts **Nightly**, with the common release quality gate
and all five target builds. After verification it updates the rolling
`nightly` prerelease. If the protected Alpine key is absent, APKs are withheld;
a configured key must pass signing and verification. Nightly's numeric
package version derives from the Cargo version and increasing workflow build
number, with exact commit metadata. Failed or older builds cannot replace a
newer successful Nightly.

**Stable** runs only when explicitly dispatched on main with a numeric
`MAJOR.MINOR.PATCH` version. It rebuilds and verifies all targets, requires
protected Alpine signing, and publishes a new non-prerelease `vMAJOR.MINOR.PATCH`
without moving existing stable tags. Independent trust and product acceptance
remain required before claiming stable support. Nightly never publishes Stable.
See the platform contract for supported targets and release boundaries.

## License

[MIT](LICENSE), copyright Arthur Koba.
