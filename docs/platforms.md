# Platforms and profiles

The Rust server and device client are separate release artifacts from one monorepo. Target support is evidence-based; successful builds do not certify embedded runtime support. See Issue #10 for current platform acceptance.

## Target strategy

| Target family | Intended role | Required evidence before support is claimed |
| --- | --- | --- |
| Windows x86-64 | Initial terminal client and server host | Real ConPTY, process-tree cleanup, file handling, credential permissions |
| Linux x86-64 | Initial client and server host | PTY, process groups, disconnect/resume and filesystem semantics |
| Linux AArch64 | ARM computers and embedded systems | Matched libc/kernel, real hardware or representative runtime verification |
| Linux ARMv7 / older ARM | Alpine devices and OpenIPC-class firmware | CPU ISA, endian/float ABI, libc/linker, kernel and firmware-specific toolchain validation |

Windows ARM64 is in the candidate build matrix; physical-device acceptance is separate. Other CPU families require a verified toolchain and execution environment. MIPS is not implicitly covered by ARM support. Bare-metal microcontrollers need a separate execution/runtime design and are not supported just because Rust can target them.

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
OS service-account preparation and service registration belong exclusively to
external package recipes. The executable prepares its own per-user or
portable runtime profile. The client does not install itself, invoke package
managers, elevate itself or register OS services.

Configured WSS startup reuses the saved identity. A bare
`rdc-client` loads the per-user profile from
`$XDG_DATA_HOME/rdc-client` (absolute XDG path) or
`$HOME/.local/share/rdc-client` on Unix, and
`%LOCALAPPDATA%/rdc-client` on Windows. The executable launched with
`--portable` instead selects `rdc-data` beside its actual executable
path, not the current directory. Alternatively use `--data-dir PATH`.
The hosted Linux launcher uses a fresh `mktemp` directory under `${TMPDIR:-/tmp}` and passes `--portable --temporary`. This mode is one connection only, never reuses a profile or reconnects, and requires explicit browser confirmation. Normal exit and handled signals remove launcher-owned files; abrupt SIGKILL may leave local files for OS cleanup. The permanent package/service and manually launched durable portable profiles are unaffected.

The two directory selectors are mutually exclusive. If the selected profile
is absent, the interactive client prompts for the server HTTPS origin;
automation passes `--server HTTPS_ORIGIN` (or the exact control WSS URL).
The client validates the origin and generates a random UUID and a signed
P-256 enrollment request using built-in Rust crypto. No hardware UUID or
external key generator is required. An existing profile is never replaced
when another server is selected or preparation is interrupted.

The profile contains:

- `device.json`: one versioned bounded JSON document with `version`,
  `server`, `device_uuid`, `private_key_base64`, `csr_base64`,
  optional `file_root` (null means launch directory), and a legacy
  provisioning compatibility marker. Base64 encodes bytes; it is not
  encryption. Unix profiles use mode 0700 and the JSON uses mode 0600.
  Windows-generated/migrated private key bytes use current-user DPAPI
  protection bound to the server origin and UUID.
- `runtime.lock`: an empty OS synchronization file, not a second
  configuration. Never delete it to recover a lock. It is released on
  exit; independent copies of a profile are not fenced by this local lock.

There is no mandatory `files/` for a new native profile. The terminal
starts in the process launch directory unless its caller specifies a working
directory. The default transfer root is also the launch directory;
`--file-root PATH` chooses an existing directory, persisted when creating a
profile, and overrides it for the current launch thereafter. A configured
relative file root is resolved against the profile directory. Ordinary file
transfers exclude nested private profile metadata by both direct and resolved
paths. The reserved legacy `files/` subtree remains accessible as user data
when it lies within the selected transfer root; it is not created by this
policy. Terminal commands retain the client's OS privileges. Live sessions,
tokens, reconnect fences and running-process handles are not restored from
JSON.

A native legacy profile is converted under the existing runtime lock:
validate and preserve the original key/UUID, preserve the signed CSR (or
generate it from the same key if absent), atomically publish and read back
the private JSON, then remove the redundant native identity files. Keep
the existing `files/` root and all user content; its access scope is not
silently broadened. Interrupted or malformed profiles fail closed.

The canonical native JSON can also be explicitly selected with
`--config FILE` in its data directory. Both Linux service recipes now use
`/var/lib/rdc-client/device.json` as the authoritative profile, with
`--legacy-config /etc/rdc-client/device.env` solely as a migration source
when JSON is absent. Migration validates the old key and signed request
(or recreates the public request from the same key), uses the existing
profile lock, publishes and verifies JSON, then removes redundant private
identity files owned by the service account. The external administrator-owned
legacy config is retained; the runtime does not edit or remove it.
A malformed existing JSON never falls back to legacy credentials.

Installed Linux services run as root, with the full operating-system privileges of the launching root process. The service uses `/var/lib/rdc-client/files` as its working directory and explicitly selects `/` as its transfer root. Private profile files are excluded from ordinary file transfers; this is not a shell sandbox. Portable/user launches retain the invoking user's privileges and their selected transfer root. Packages prepare root-owned private directories without generating identity or enabling a service. When upgrading an old service-account installation, stop that daemon before transferring ownership of the profile metadata to root; do not recursively change user files or remove the historical account. Explicit foreground setup (run as root on Linux, substituting the intended HTTPS origin) is:

```sh
cd /var/lib/rdc-client/files
/usr/bin/rdc-client --data-dir /var/lib/rdc-client --file-root /var/lib/rdc-client/files --server https://your-rdc-server --once
```

Open the private confirmation link and click Confirm device before starting the
service. Foreground preparation selects the empty package-created work directory;
the root service explicitly overrides the transfer root to `/` at launch. For offline preparation add `--init` instead of `--once` and
complete pairing in a later foreground launch. The package-created empty
work directory is accepted only when explicitly selected; nonempty
unrecognized state still fails closed. Service-mode startup never creates
a new identity or displays pairing codes in the journal. Explicitly
start/enable the systemd or OpenRC service only after approval. An existing
service's identity is migrated at its next deliberate restart, not during package installation. The root-account ownership transition may stop the historical daemon; it never starts the new one automatically.
The current full explicit CLI identity flags remain supported for existing
operator automation and legacy gRPC; mixing those flags with profile
selection is rejected. Explicit CA trust input remains supported for test
environments. Proxy I/O is still disabled unless the operator supplies
`--enable-http-proxy` at startup.

Profile loading rejects linked/reparse-point leaf objects, malformed or
oversized config, and on Unix state/key permissions accessible to other
users or writable shared configuration/root metadata. Existing Windows
profiles require operator/installer-protected OS ACLs; native ACL validation and cross-user/machine DPAPI acceptance remain open. See Issue #10 for native profile and physical Windows acceptance evidence. A missing key in an
existing profile does not trigger automatic replacement. Native profile
creation does not approve the device: a separate TLS/WSS pairing exchange
proves the saved key, then prints one private same-origin HTTPS confirmation
link with a one-time credential in its fragment and the same manual code.
The client waits for explicit authenticated browser confirmation before
connecting the control channel. `--init` is the offline preparation mode.
`--pair` explicitly requests fresh pairing of a released permanent device
using its existing key. Any account may confirm after self-unlink; at most
one active grant is allowed. Administrative revocation is not a release. Service-mode `--config` consumes an already prepared identity;
legacy explicit identity flags remain operator-provisioned. Migration
between different machines/users or
rotation to another key remains a separate explicit operation.

Local connection management is a separate offline CLI mode:
`--status`, `--logout`, and `--resume` accept only the existing profile
selectors (`--portable`, `--data-dir`, and canonical `--config`).
`--status` reports validated local identity, connection intent and a
best-effort runtime lock snapshot, not remote presence. A missing native
profile is not generated. Logout/resume require the exclusive runtime lock
and an existing validated native document; they atomically replace only
the connection-intent field, retaining UUID, protected key, CSR and files.
An optional `connection_paused: true` field is absent on older documents
and omitted again on resume. This is a local pause, not account unlink or
device-key revocation; it is not an OS-level security boundary against a
separately provisioned client. Stop an installed service before changing
its profile, then start it explicitly after resume. The CLI does not stop,
start or install OS services. A normal paused invocation exits successfully
without connecting; explicit `--once` and `--pair` fail until resumed.
`--init` remains offline and does not clear a pause. Do not downgrade a
paused profile to a client that does not understand the field.

`--info` reports native OS/hostname/CPU/memory and executable target/build
facts as JSON. It does not create identity, connect to the server or expose
credentials. These are descriptive facts, not authorization proofs. Missing
platform facts remain unavailable. First-run confirmation shows bounded
system facts; persistent inventory currently retains hostname, OS and
architecture, not the complete machine-information snapshot. The Linux local WSS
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
removal of the Linux `remote-device-commander` package requests signed
self-revocation and archives the profile on confirmation. Failure leaves
a warning and the profile for recovery. User files remain in place.
`remote-device-commander start|stop|status` controls the existing
`rdc-client` service without changing registration. RPM is
targeted at Fedora/RHEL-family systemd distributions, not every RPM-based
distribution. Package extraction must reproduce the portable executable
byte-for-byte.

`scripts/package-client-windows.ps1` validates PE architecture and packages
the existing executable into a portable EXE and a separate per-user MSI.
The candidate MSI installs the executable under
`%LOCALAPPDATA%/Remote Device Commander/` and registers that directory on
the user PATH. Full uninstall runs the installed executable as the current
user before RemoveFiles. It requests signed WSS revocation for the default
`%LOCALAPPDATA%/rdc-client/device.json` and archives the identity only
after acknowledgement. A missing profile needs no action. Busy, invalid
or offline profiles remain in place and local removal can finish.
Repair and major upgrades skip retirement. See [Windows removal](installation.md#remove-on-windows).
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

The Nightly workflow (`.github/workflows/client-artifacts.yml`) runs on main pushes and is reused by the explicitly dispatched Stable workflow. Both run the same release checks and following candidate matrix. Each target is compiled once with WSS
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

These are **candidate gates**; exact-run results and supported targets are recorded in Issue #10. Each job records actual target/build checks, package evidence
and SHA-256 files. The final bundle job requires all five target jobs
to pass, verifies their exact commit, version, target set, acceptance
metadata and every checksum, then creates a complete static download
catalog and global SHA256SUMS. The result is one authenticated CI
artifact, explicitly labelled candidate; a missing target, corrupted
file or failed gate prevents bundling.

### Protected Alpine package signing

The reusable protected `client-alpine-signing.yml` workflow is called after the
successful bundle in Nightly or Stable. In the `release` GitHub Environment,
it checks whether the existing owner-provisioned `RDC_ALPINE_APK_SIGNING_KEY`
is available. Each reusable-workflow caller explicitly forwards this named
secret; the signing job resolves it from its protected `release` environment,
which takes precedence. Declaring a required workflow secret verifies the
handoff, not that its value is nonempty. The job downloads the exact verified
bundle, verifies its checksums and commit, and prepares isolated Alpine
builders before using the key. A missing
key explicitly withholds APKs in Nightly and blocks Stable. If a configured
key fails validation or signing, publication fails. The existing packager's
`--offline` mode requires preinstalled dependencies and is run in a
container without networking. The key stays in an owner-only temporary
runner directory, mounted read-only and removed after signing; it is
not a build argument, runtime variable or release artifact.

The protected step validates RSA-4096, derives the common public key
`rdc-alpine-apk-release.rsa.pub`, and signs APKs around the already
accepted portable executable bytes. Supply `expected_public_key_sha256`
(the SHA-256 of DER SubjectPublicKeyInfo) to reject a different key.
Both channels pin the previously verified public-key fingerprint for continuity
with the existing owner-provisioned key. Independent comparison to the owner's archived public
key remains a separate stable-release trust decision; continuity alone is
not that independent proof.
A clean Alpine rootfs rejects the package without the public key, then
verifies its signature, installation, payload identity, self-check and
state-preserving removal with the public key only. ARM64 and ARMv7
signing/installation checks in this job are emulated. The resulting
signed Alpine candidate archive includes only three APKs, the public
key, checksums and signing/verification evidence. This does not sign
Android APKs, Windows binaries/MSIs, RPM/DEB files or the global
release manifest. Nightly and Stable combine verified signed APKs with
the other candidate payloads; the signing helper itself does not publish.

Physical WSS, Windows profile ACLs, optional Windows service integration, booted Linux services, embedded runtime, release trust and the public download catalog require separate evidence. Remaining target and release gaps are tracked in Issues #5, #7 and #10. Candidate artifact upload is
not public release publication or production server deployment.

## Release channels and portable launcher

Every push to main starts Nightly, including the shared release quality gate
and complete candidate matrix. A successful bundle is required to update
the one rolling `nightly` GitHub prerelease. If the protected Alpine key is
absent, explicitly withhold APKs and their key while publishing the remaining
verified native artifacts. A configured key must pass signing and verification.
Do not publish APKs signed with ephemeral CI keys.
The native numeric package version adds the workflow run number to the base
Cargo patch version and appends the short commit as build metadata. MSI/APK
receive the numeric version; binary version and machine information report the
same build identity. The version generator fails closed on MSI field overflow.

Publication uploads and checks all version-qualified assets before updating
`latest.txt` (asset prefix and run number). Older completed builds cannot
move the pointer backwards. Retain the current and previous prefix for
in-flight downloads. A failed build never replaces the successful pointer.
Nightly is never marked GitHub Latest, never updates a stable tag, and is
not an independently accepted stable release. Stable publication is an
explicit separate operation: run the Stable workflow on main with a numeric
`MAJOR.MINOR.PATCH` version. It rebuilds and tests all targets, requires
protected APK signing and creates a new `vMAJOR.MINOR.PATCH` non-prerelease.
Existing stable tags and releases cannot be overwritten. Build metadata
retains the commit; package numeric versions are chosen explicitly and are
not guaranteed to upgrade from a higher-numbered Nightly. No automatic
stable promotion is configured.

The hosted `/downloads` route selects GitHub Latest (Stable); `/downloads/nightly`
selects the rolling prerelease. The `/scripts/connect.sh` Linux launcher defaults
to Stable and one-session Portable. Explicit `--nightly` selects development
builds; `--install` selects native package installation. The two selectors are
independent (`--stable` and `--portable` are also explicit choices). Conflicting
selectors and unknown arguments fail before downloading. Stable publication
includes `latest.txt` with its exact asset prefix, resolved through GitHub Latest;
Nightly uses its separate rolling pointer. Missing Stable never falls back to
Nightly. Both pointers are revalidated and subsequent downloads use the exact
release tag and version-qualified filenames.

The launcher selects Linux x86-64/AArch64/ARMv7 hard-float and verifies the
selected file against SHA256SUMS. Portable runs native self-check and starts
a fresh private `rdc-portable.*` directory under the system temp directory.
The one-session profile is retired on disconnect; normal exit and handled
signals remove launcher-owned files. Portable inherits caller privileges and
does not install a service. Explicit `--install` requires root and selects an
existing package manager (Alpine apk, Debian-family apt-get, or RPM); ARMv7
RPM is unsupported. It installs the verified native package without automatic
enrollment or service start, then prints the foreground pairing and service
instructions. Existing profile state is retained. APK requires an already
trusted release key and successful apk verification; no unsigned fallback or
automatic trust-root installation occurs. Package manager dependency and
version rules apply; no forced downgrade.

The former `/connect.sh` URL redirects to the new path. Explicit
`--server HTTPS_ORIGIN` selects a self-hosted server for the portable session
or printed installation/pairing instructions. Portable also supports explicit
`--enable-http-proxy` and `--file-root PATH`. The hosted default is a launcher
property, not a generic binary default. SHA-256 integrity over HTTPS is not
an independent publisher signature.

## System curl

System `curl` may assist enrollment diagnostics or ordinary HTTP downloads. It is not a mandatory subprocess for continuous terminal transport. A future system-libcurl WSS adapter is possible only when the target's libcurl version/build exposes the required bidirectional WebSocket API. CLI curl and linked libcurl are different interfaces; existing embedded curl installations are not proof of compatibility.

## Server deployment

Start with one server service, SQLite on a local persistent volume, TLS ingress, and outbound device connections. No separate database container is required by default. An installation can select external PostgreSQL through the persistence adapter when needed. Container deployment is optional for server hosts and not required on targets. Do not mount the host Docker socket or toolchain directories into devices by default. Environment identity, network, public endpoint, access policy, and retention are operator configuration.

Client artifact build, package and deployment evidence are recorded separately. Evidence for one binary/package/ABI does not establish support for other targets. Release signing and public distribution must be accepted before advertising verified downloadable releases.
