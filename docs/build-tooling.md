# Build tooling and integrated verification

The integrated gate uses the typed Cargo graph checker (`(cd tools/architecture-check && cargo run --locked --)`), pinned service-owned Bun tooling in `services/frontend/`, strict Biome with cognitive complexity 15, and Steiger's recommended FSD rules. `bun run test:quality` asserts actual CLI diagnostics for explicit `any`, excessive complexity and an upper-layer import from `shared`; isolated invalid sources live under `services/frontend/quality-fixtures` and are excluded from ordinary linting. The nested Biome fixture configuration extends the frontend-owned Biome policy and only changes its input scope. `docs/reference/mcp/` preserves MCP source/provenance evidence, while `shared/contracts/http/` owns the generated OpenAPI contract; both are outside the frontend Biome scope; Rust and contract behavior have separate checks. The Node-only tooling/config override permits Node built-ins; configuration exports require a narrow default-export exception.

Install frontend dependencies from `services/frontend/` with `bun install --frozen-lockfile --ignore-scripts`. Node 24.19.0 is pinned for hook/CI tooling; Bun 1.4.0 is the supported minimum (newer stable Bun versions are accepted). CI uses Bun 1.4.0 to verify the lower bound. The root gate checks those requirements, the tooling's strict TypeScript check, policy conformance tests, the complete Cargo graph and the existing Rust checks. On Windows GNU hosts, provide a complete approved GNU host tool directory through `PATH` or `RDC_MINGW_BIN`; the gate diagnoses missing `gcc`, `as` and `dlltool` and never installs a compiler. Build-only `protoc-bin-vendored` is a locked project dependency, not a global installation. A local host build does not establish cross-target or CI readiness.

Every local Rust package must declare `[package.metadata.rdc]` with `service` (`client`, `server`, `shared`, `build`) and `layer` (`domain`, `application`, `adapters`, `runtime`, `wire`, `tool`) consistent with its path. Existing service-root manifests are allowed runtime aliases. Every external dev dependency requires a nonempty reason in `test_dependencies`; that reason authorizes neither normal nor build edges. The checker rejects incomplete metadata, renamed/target-specific forbidden edges, cross-service/reverse-layer edges, selected transitive infrastructure leaks and first-party cycles. Pure support feature unification such as UUID/Serde is allowed. The all-feature graph is policy evidence; a standalone minimal-client build still needs its own dependency-tree and artifact acceptance.

The integrated gate requires the actual frontend application, strict TypeScript/SFC checks, FSD, tests and production build. An absent expected package must fail rather than pass a filtered workspace command. The frontend package owns its typecheck, FSD, test, build and browser-smoke scripts. The server owns deterministic OpenAPI export; pinned TypeScript generation and schema/type drift checks validate the shared HTTP boundary. Maintain positive and negative tooling fixtures when these boundaries change. See [Issue #5](https://github.com/KobaProduction/remote-device-commander/issues/5) for remaining distribution and build acceptance.

## Host release and acceptance tooling

Repository-owned release orchestration and acceptance scripts use the existing pinned Node.js runtime and standard library, not Python. `scripts/client-release.mjs` owns version selection, candidate staging, and release preparation. The integrated Linux gate executes the release, launcher, publication and native Cargo artifact-path fixtures via `node --test`. Native profile tests run against each built artifact in the target matrix; the isolated WSS and OTLP scenarios remain opt-in as described in [development.md](development.md). None of these host-only scripts is a client or server runtime dependency.

## Disk-conscious Rust compilation

Cargo's default unoptimized development/test profiles emit extensive full
DWARF/PDB debug symbols for every dependency and write incremental object
caches. Repeated `cargo check`, Clippy, `cargo test` and binary builds can
accumulate many gigabytes in `target/`. **Do not use `cargo clean` as an
automatic stage**: it destroys reusable build outputs and can cause the next
verification to recompile the entire graph.

The independently owned `services/server/Cargo.toml` and `services/client/Cargo.toml` set *dev* and *test* profiles to
`debug = "line-tables-only"`, `incremental = false`, and zero debug info for
third-party dependency packages. This preserves concise first-party stack
traces, avoids large full-source dependency symbols, and prevents accumulating
incremental caches. Production/release profiles remain unchanged. These
settings are repository-owned, so the local quality gate, pre-push hook and
applicable CI checks use the same defaults without Docker or PostgreSQL.

The end of `scripts/verify.sh` smoke-tests the **already built** client/server
executables; the script respects each independent Cargo workspace's native target/build configuration and resolves its binary directory through `cargo metadata`, respecting explicit caller overrides, `CARGO_BUILD_TARGET`, and Windows `.exe`. Host-managed intermediate caches remain the host's responsibility. Do not use separate
`cargo run -p remote-device-commander` / `cargo run -p rdc-server` after an integrated two-workspace
build as a quality-gate shortcut: a different feature-unified dependency
graph may trigger **another** large build. The smoke gate fails closed if
an expected executable is absent.

For an explicit, disk-expensive source-level debugging session, override the
profile **only for that invocation** (and plan to reclaim its artifacts):

```sh
CARGO_PROFILE_DEV_DEBUG=2 CARGO_INCREMENTAL=1 \
  cargo --config 'profile.dev.package."*".debug=2' build --locked -p remote-device-commander
```

Replace `DEV`/`dev` with `TEST`/`test` for test-profile debugging. `CARGO_BUILD_JOBS`
remains an operator-configurable memory/parallelism knob; for a constrained
shared host use `CARGO_BUILD_JOBS=1 ./scripts/verify.sh`. Avoid varying
`RUSTFLAGS`, profiles, feature combinations or toolchains arbitrarily across
repeated verification runs: Cargo may keep separate compiled dependency copies.

The server Dockerfile uses a bounded default of four Cargo jobs (the existing
build argument remains overridable) and BuildKit cache mounts for the registry
and the server release target. Only the installed binary leaves the build
stage. Cache retention depends on the builder; a cold builder may still
compile the full graph. Do not clear the builder cache as part of normal
redeployment.

Inspect the actual checkout before more builds with `du -sh target` and
`df -h .` (on Linux). `cargo clean` is a **manual** reset only when the
operator agrees to discard the cache. Verification does not delete arbitrary
checkout files, alter other agents' compilation, or run background cleanup.

The same local Serena connection now supports Rust and Vue/TypeScript. Before each source lease verify the actual selected checkout, LSP readiness and a symbol query; the checked-in project settings pin the language services but cannot prove another host's runtime state. The isolated negative `Probe.vue` intentionally calls a string method on a number; successful readiness requires the real template TS2339 diagnostic and TypeScript-to-Vue references, not only file recognition.
