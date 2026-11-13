# Reference projects and implementation decision

Research reviewed on 2026-11-09. These notes reflect documentation, repository metadata, and selected source inspection. The alternative projects have not been built or exercised in our environment. Recheck their current status and licenses before adopting code or dependencies.

## Decision

Implement Remote Device Commander ourselves in Rust. The reviewed alternatives do not demonstrate the complete combination of our required MCP behavior, outbound device connections, Windows/Linux/embedded targets, and interchangeable gRPC and WSS + Protobuf transports.

Remote Desktop Commander is the reference for the agent-facing experience: device selection, familiar tool names, terminal sessions, process interaction, output reading, and file operations. Our implementation remains independent of its hosted service and infrastructure. Compatibility must be verified against concrete schemas and behavior; it is not an existing bootstrap feature.

Use Rust for as much of the system as practical: device executable, server, protocol handling, CLI, terminal/filesystem adapters, and integrations. Do not add a required Node.js or Python runtime to managed devices. This does not prohibit OS APIs, system libraries, existing Rust crates, external OIDC providers, or build tooling where justified. The owner has separately selected Vue/TypeScript for the operator web UI; see [frontend](frontend.md). Its build tooling is not a device runtime requirement.

The default is to reuse suitable maintained libraries behind our ports. A reference link is not a dependency selection, a license grant, or evidence that an entire product should be forked. Keep our MIT license; preserve required licenses and notices if third-party code is later incorporated.

The [Rust stack decision](stack.md) evaluates libraries independently of these projects. Distant, Tunshell, and the alternatives below remain mechanism/behavior references; their dependency choices are not our default and their full runtimes are not selected dependencies.

## Primary compatibility references

The complete observed tool inventory, reference profile separation, pinned-source provenance and missing schema/result evidence are owned by [MCP compatibility](mcp-compatibility.md) and the [reference registry](../contracts/mcp/reference/registry.json). Public local source, observed remote signatures and proprietary hosted behavior are different evidence profiles; none alone establishes drop-in runtime parity.

### DesktopCommanderMCP

- [Source repository](https://github.com/wonderwhy-er/DesktopCommanderMCP)
- [Remote device setup and behavior](https://github.com/wonderwhy-er/DesktopCommanderMCP/blob/main/src/remote-device/README.md)
- [License](https://github.com/wonderwhy-er/DesktopCommanderMCP/blob/main/LICENSE)

Study public tool schemas and observable behavior, particularly `list_devices`, `start_process`, `interact_with_process`, `read_process_output`, `list_sessions`, and `force_terminate`. Preserve familiar external parameters through the MCP adapter while keeping internal device/session identities typed and distinct from OS PIDs. The local implementation is MIT-licensed and uses the Node.js ecosystem; it is not our intended device runtime.

### Remote Desktop Commander hosted service

- [Public repository, documentation, and manifests](https://github.com/desktop-commander/remote-desktop-commander)

Study the pairing and remote-use experience. Its public repository explicitly says that the hosted service implementation is not open source. It is not a server codebase we can adopt or fork from those public files.

## Rust foundations to evaluate

| Project | Relevant mechanisms | Gap relative to our product |
| --- | --- | --- |
| [Distant](https://github.com/chipsenkbeil/distant) | Rust filesystem/process operations, PTY, reusable client/server interfaces; MIT or Apache-2.0 | Alpha-stage toolkit, not our complete MCP device control plane or enrollment system |
| [Tunshell](https://github.com/TimeToogo/tunshell) | Rust remote shell and relay, static client builds, Windows and several ARM Linux targets; MIT | Primarily temporary shell sessions; does not provide our full registry, MCP access model, and resumable file-transfer contract |

For Distant, consult the [overview](https://distant.dev/about/overview) and [library API](https://docs.rs/distant-core/latest/distant_core/) when assessing adapter boundaries. Published APIs and repository development may differ; select an explicit version only after inspection.

For Tunshell, its README distinguishes successful builds from tested targets. Neither a listed ARM build nor static linking proves compatibility with a particular Alpine/OpenIPC firmware, libc, CPU ABI, or kernel. Preserve that distinction in our own support matrix.

Evaluate terminal/process libraries such as [portable-pty](https://docs.rs/portable-pty/latest/portable_pty/) before writing OS bindings. This is a candidate, not a selected dependency. Measure dependency footprint and validate Windows/Linux behavior and embedded viability before adoption.

## Closest whole-system alternatives

### MeshCentral and MeshAgent

- [MeshCentral server](https://github.com/Ylianst/MeshCentral)
- [MeshAgent device executable](https://github.com/Ylianst/MeshAgent)
- [Documentation](https://docs.meshcentral.com/meshcentral)
- [Existing community MCP adapter](https://github.com/EynaExp/meshcentral-mcp)

Useful reference for device lifecycle, remote terminal/files, permissions, and later desktop capabilities. MeshAgent documents WSS connections and builds for Windows/Linux and several CPU families, including ARM and MIPS. The server is in the Node.js ecosystem and the native agent is not a Rust implementation. MeshCentral and MeshAgent use Apache-2.0.

The community MCP adapter demonstrates a possible bridge but is a separate young project. No explicit license file was found in that adapter during review. Do not assume the upstream server's license covers adapter code. We are not adopting the full platform.

### Open Remote Commander

- [Repository and implementation status](https://github.com/alex-mextner/open-remote-commander)
- [Process-session implementation](https://github.com/alex-mextner/open-remote-commander/blob/main/internal/processmgr/manager.go)
- [Device framing](https://github.com/alex-mextner/open-remote-commander/blob/main/internal/protocol/frame.go)
- [Build targets](https://github.com/alex-mextner/open-remote-commander/blob/main/.goreleaser.yaml)

A Go server/agent with outbound WebSocket connections, MCP tools, pairing, file/process operations, and external OAuth token introspection. Apache-2.0. A close product-shape reference, but described as an engineering preview with no published releases found during review.

Selected source inspection found stdin/stdout pipes in the process manager rather than PTY/ConPTY, JSON WebSocket frames rather than Protobuf, and amd64/arm64 release build targets rather than older 32-bit ARM targets. Study its routing and enrollment boundaries; do not treat its familiar tool names as proof of complete interactive-terminal compatibility.

### Open Remote MCP

- [Repository](https://github.com/Jennifer9911/open-remote-mcp)

A TypeScript/Node.js relay and device agent with outbound WSS, pairing, dashboard, file tools, and optional shell execution. MIT. Useful for examining end-to-end user flows; its required runtime and built-in OAuth implementation differ from our thin Rust client and external-provider direction.

### remote-mcp

- [Repository](https://github.com/chat812/remote-mcp)

A Rust MCP host and HTTP agent, with SSH fallback, PTY, file operations, jobs, and Windows UI functionality. Its MCP host connects to devices through HTTP/SSH, rather than devices opening our required persistent outbound connection. No explicit license was found during review. Keep as a reference for comparison; do not copy code without resolving licensing.

## Other reviewed directions

- [ReMCP](https://github.com/getremcp/remcp): public MIT device client/runtime, outbound pairing, and binary transfers. The reviewed public repository is client/runtime-focused, not a complete demonstrated self-hosted replacement server. Its Node.js runtime also differs from our embedded client requirements.
- [Rust Desk Light](https://github.com/marlkiller/rust-desk-light): Rust relay/headless client and terminal/files/desktop features, Apache-2.0. Uses its own TCP/UDP protocol and shared-token model; its README warns that transport is not end-to-end encrypted. It does not establish a match for our MCP/OIDC and transport contracts.
- [RustDesk](https://github.com/rustdesk/rustdesk): Rust desktop-oriented reference for future graphical work. AGPL-3.0; it is not a ready MIT terminal-first MCP implementation. Do not assume code can be copied under our MIT license.
- [OpenRPort](https://github.com/openrport/openrport): Go remote-management system to consult for fleet and operational concepts; it is not our Rust MCP implementation.

## How to use these references

Before selecting a component, record the specific mechanism needed, inspect the current source/license and dependency graph, and verify it through a narrow adapter experiment. Do not import entire products to obtain a single mechanism. Prioritize terminal/files and both required transports before optional desktop features. The project contracts in [architecture](architecture.md), [protocol](protocol.md), [security](security.md), and [platforms](platforms.md) remain authoritative for our implementation.
