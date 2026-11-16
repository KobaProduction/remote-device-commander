# Platforms and profiles

The Rust server and device client are separate release artifacts from one monorepo. This foundation is checked on Windows and Linux hosts; that does not certify embedded runtime support.

## Target strategy

| Target family | Intended role | Required evidence before support is claimed |
| --- | --- | --- |
| Windows x86-64 | Initial terminal client and server host | Real ConPTY, process-tree cleanup, file handling, credential permissions |
| Linux x86-64 | Initial client and server host | PTY, process groups, disconnect/resume and filesystem semantics |
| Linux AArch64 | ARM computers and embedded systems | Matched libc/kernel, real hardware or representative runtime verification |
| Linux ARMv7 / older ARM | Alpine devices and OpenIPC-class firmware | CPU ISA, endian/float ABI, libc/linker, kernel and firmware-specific toolchain validation |

Windows ARM64 and other CPU families may be added after establishing a verified target toolchain and execution environment. MIPS is not implicitly covered by ARM support. Bare-metal microcontrollers need a separate execution/runtime design and are not supported just because Rust can target them.

OpenIPC firmware can use older uClibc/glibc toolchains. Alpine generally uses musl. One generic ARM binary cannot be assumed compatible with both. Static linking does not remove kernel/syscall, PTY, CPU, or TLS constraints.

Record an artifact's complete target triple, minimum runtime requirements, enabled capabilities, and tested firmware/OS. Cross-compilation success alone is not runtime acceptance. Do not publish untested architecture claims or arbitrary minimum kernel/Windows versions.

## Build profiles

- **Minimal:** terminal/files, device identity, **control WSS plus lazy data WSS when demanded**, and optional device-local HTTP proxy code when supported. The second connection consumes no TLS/session memory when dormant. **Proxy runtime behavior is always disabled by default** and requires an explicit device-client launch switch; no GUI, browser engine, Node, Python, or mandatory container runtime on the device.
- **Desktop (future):** optional screenshot/input/clipboard adapters, including supported ARM desktop targets. Features remain disabled at runtime until explicitly granted.
- **Server:** MCP, registry, authorization, operation routing, persistence, and transport listeners. Server-only dependencies do not enter client builds.

**WSS is the primary device transport:** one persistent control WSS and one on-demand auxiliary WSS when files/HTTP need it. For size-constrained clients the baseline builds **WSS-only**, with the proxy feature compiled separately and off by default at runtime. Existing gRPC remains an optional compatibility adapter; no new file/proxy feature is assumed to work through gRPC without explicit implementation and acceptance. Publish the selected feature/capability set and measured dependencies.

The [stack decision](stack.md) selects mainstream Rust TLS/network adapter libraries, with platform-sensitive providers and features still subject to validation. Measure executable size, control-only idle RSS, incremental auxiliary WSS/TLS memory, active multiplexed-stream RSS, CPU use, control-command latency under data-channel saturation, reconnect cost and dependency footprint on representative small targets before certifying a minimal profile. [Auxiliary channel contract](data-channel.md) owns wake/sleep, timeouts and bounds. The minimal client must not depend on Axum, MCP, SeaORM, or server database drivers. Device-side HTTP proxying uses a narrowly scoped HTTP client adapter behind application ports rather than an HTTP/MCP server on the device.

## System curl

System `curl` may assist enrollment diagnostics or ordinary HTTP downloads. It is not a mandatory subprocess for continuous terminal transport. A future system-libcurl WSS adapter is possible only when the target's libcurl version/build exposes the required bidirectional WebSocket API. CLI curl and linked libcurl are different interfaces; existing embedded curl installations are not proof of compatibility.

## Server deployment

Start with one server service, SQLite on a local persistent volume, TLS ingress, and outbound device connections. No separate database container is required by default. An installation can select external PostgreSQL through the persistence adapter when needed. Container deployment is optional for server hosts and not required on targets. Do not mount the host Docker socket or toolchain directories into devices by default. Environment identity, network, public endpoint, access policy, and retention are operator configuration.

Deployment manifests, container images, release signing, and architecture release matrices will be added with runnable services. No placeholder deployment is included that claims this bootstrap can serve traffic.
