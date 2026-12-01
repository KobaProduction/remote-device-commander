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

## Native client startup and packaging

The portable executable and native installer payload for each target/profile
are the **same compiled client**. Installation, uninstallation, PATH changes,
account/directory preparation and service registration belong exclusively to
external package recipes. The client does not install itself, invoke package
managers, elevate itself or register OS services.

Configured WSS startup reuses an already approved identity. A bare
`rdc-client` loads the per-user profile from
`$XDG_DATA_HOME/rdc-client` (absolute XDG path) or
`$HOME/.local/share/rdc-client` on Unix, and
`%LOCALAPPDATA%/rdc-client` on Windows. The executable launched with
`--portable` instead selects `rdc-data` beside its actual executable
path, not the current directory. Alternatively use `--data-dir PATH`.
The two directory selectors are mutually exclusive.

The profile contains:

- `device.env`: bounded, literal UTF-8 data with exactly
  `RDC_SERVER=wss://host/device/v1/connect` and
  `RDC_DEVICE_UUID=<approved UUID>`. Blank lines and comments are allowed.
  No shell evaluation, secret values or persistent HTTP proxy switch.
- `device.key`: operator-provisioned approved P-256 PKCS#8 private key.
- `files/`: the explicit local transfer root.
- `runtime.lock`: an OS-locked file maintained by the runtime. Never delete
  it to recover a lock; it is released on exit. This prevents simultaneous
  configured launches of the **same profile**, not copies of an identity
  placed in different profiles.

`--config FILE` selects an explicit separately provisioned configuration
file. The Linux service recipe uses
`rdc-client --data-dir /var/lib/rdc-client --config /etc/rdc-client/device.env`.
The current full explicit CLI identity flags remain supported for existing
operator automation and legacy gRPC; mixing those flags with profile
selection is rejected. Explicit CA trust input remains supported for test
environments. Proxy I/O is still disabled unless the operator supplies
`--enable-http-proxy` at startup.

Profile loading rejects linked/reparse-point leaf objects, malformed or
oversized config, and on Unix state/key permissions accessible to other
users or writable shared configuration/root metadata. Existing Windows
profiles require operator/installer-protected OS ACLs; native ACL validation
and Windows profile acceptance remain open. No missing key is silently
generated or enrolled by this startup path. Self-service browser pairing
and explicit identity migration remain separate work. The Linux local WSS
E2E exercises launch through PATH, competing profile rejection, and the same
executable in portable mode after moving an isolated test profile.

### External release candidates

`scripts/package-client-linux.sh TARGET VERSION BINARY OUT [portable|deb|rpm|all]`
validates ELF architecture, endian/class, loader/library requirements and
absence of builder RPATH/RUNPATH. Static musl candidates must have no
interpreter or dynamic dependencies. The DEB/RPM recipes share external
preparation/removal scriptlets and use an optional, non-enabled systemd
unit. Installation does not start or approve a device; an active service
requires a deliberate restart after quiescing its sessions. Ordinary
removal preserves device identity/configuration and user files. RPM is
targeted at Fedora/RHEL-family systemd distributions, not every RPM-based
distribution. Package extraction must reproduce the portable executable
byte-for-byte.

`scripts/package-client-windows.ps1` validates PE architecture and packages
the existing executable into a portable EXE and a separate per-user MSI.
The candidate MSI installs the executable under
`%LOCALAPPDATA%/Remote Device Commander/` and registers that directory on
the user PATH, not enrollment or system-service installation. Its removal
preserves the separate runtime state in `%LOCALAPPDATA%/rdc-client`.
The recipe uses externally supplied WiX; the candidate build
pins the MS-RL-licensed WiX 5.0.2 tool as a build-only dependency. No WiX or
.NET runtime dependency enters the client. A release must have an immutable
MSI-compatible numeric version; commit-suffixed candidate builds are not
same-version upgrade acceptance.

`scripts/package-client-alpine.sh TARGET VERSION BINARY OUT SIGNING_KEY`
builds a native APK v2 package using Alpine abuild on the matching ISA
and reuses the ELF admission checks. It installs the same static musl
executable as the portable/DEB/RPM variants, prepares the same protected
state, and ships an optional, non-enabled OpenRC service. APK version
fields are numeric like MSI; the build commit is separate metadata.
The caller supplies the signing key and only its public key accompanies
the package. CI uses an ephemeral candidate key, not a public release
trust root.

The manually dispatched `.github/workflows/client-artifacts.yml` defines
the following candidate matrix. Each target is compiled once with WSS
and optional-at-runtime HTTP proxy support:

| Target | Portable | External packages | Execution check |
| --- | --- | --- | --- |
| Linux x86_64 musl | ELF | DEB, RPM, APK | Native |
| Linux AArch64 musl | ELF | DEB, RPM, APK | Native |
| Linux ARMv7 hard-float musl | ELF | DEB, APK | QEMU user-mode |
| Windows x86_64 MSVC | EXE | MSI | Native |
| Windows ARM64 MSVC | EXE | MSI | Native |

ARMv7 uses a pinned cross compiler; the matching Debian 13 armhf and
Alpine 3.22 armv7 rootfs images run under emulation. No ARMv7 RPM support
is claimed for Fedora 44, which does not provide that architecture.
The Linux jobs share a package lifecycle fixture: install a synthetic
lower package version, upgrade to the candidate, repeat installation,
and remove while preserving the service account, protected key,
configuration and local files. APK also verifies signatures and
reinstalls after removal. Windows checks MSI extraction, per-user
installation, numeric version upgrade, PATH and uninstall. The
predecessors contain identical executable bytes, so these checks test
package lifecycle rather than compatibility with an older runtime.
Native DEB checks use Ubuntu; native RPM checks use digest-pinned
Fedora 44; Alpine APK checks use a separate clean Alpine 3.22 rootfs.
Rootfs tests do not establish booted systemd/OpenRC operation.

These are **candidate gates**, not an assertion that the matrix has
passed. Each job records actual target/build checks, package evidence
and SHA-256 files. The final bundle job requires all five target jobs
to pass, verifies their exact commit, version, target set, acceptance
metadata and every checksum, then creates a complete static download
catalog and global SHA256SUMS. The result is one authenticated CI
artifact, explicitly labelled candidate; a missing target, corrupted
file or failed gate prevents bundling.

### Protected Alpine package signing

The separate manually dispatched `client-alpine-signing.yml` workflow
promotes an exact successful `client-artifacts.yml` run from `main`.
It downloads the five per-target candidates, repeats the staging and
checksum gates in the `release` GitHub Environment, and prepares isolated
Alpine builders before using the private key. Only the signing step receives the owner-
provisioned `RDC_ALPINE_APK_SIGNING_KEY` secret. The existing packager's
`--offline` mode requires preinstalled dependencies and is run in a
container without networking. The key stays in an owner-only temporary
runner directory, mounted read-only and removed after signing; it is
not a build argument, runtime variable or release artifact.

The protected step validates RSA-4096, derives the common public key
`rdc-alpine-apk-release.rsa.pub`, and signs APKs around the already
accepted portable executable bytes. Supply `expected_public_key_sha256`
(the SHA-256 of DER SubjectPublicKeyInfo) to reject a different key.
An empty fingerprint is allowed only as a bootstrap candidate; its
metadata explicitly records that independent owner matching is not yet
confirmed. Before public distribution, confirm and pin that trust root.
A clean Alpine rootfs rejects the package without the public key, then
verifies its signature, installation, payload identity, self-check and
state-preserving removal with the public key only. ARM64 and ARMv7
signing/installation checks in this job are emulated. The resulting
signed Alpine candidate archive includes only three APKs, the public
key, checksums and signing/verification evidence. This does not sign
Android APKs, Windows binaries/MSIs, RPM/DEB files or the global
release manifest, and does not publish to the production site.

Physical Windows/Linux WSS, Windows native profile
ACL, optional Windows service integration, booted Linux services,
specific embedded targets, release trust and the public download
catalog are additional release boundaries. Candidate artifact upload is
not public release publication or production server deployment.

## System curl

System `curl` may assist enrollment diagnostics or ordinary HTTP downloads. It is not a mandatory subprocess for continuous terminal transport. A future system-libcurl WSS adapter is possible only when the target's libcurl version/build exposes the required bidirectional WebSocket API. CLI curl and linked libcurl are different interfaces; existing embedded curl installations are not proof of compatibility.

## Server deployment

Start with one server service, SQLite on a local persistent volume, TLS ingress, and outbound device connections. No separate database container is required by default. An installation can select external PostgreSQL through the persistence adapter when needed. Container deployment is optional for server hosts and not required on targets. Do not mount the host Docker socket or toolchain directories into devices by default. Environment identity, network, public endpoint, access policy, and retention are operator configuration.

Client artifact build, package and deployment evidence are recorded separately. A verified local x86-64 GNU binary and DEB do not establish native support for the other candidate targets. Release signing and public distribution must be accepted before advertising verified downloadable releases.
