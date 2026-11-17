# RDC Server

Independent Rust Cargo workspace for the control/MCP/HTTP server.

## Layout

- `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`: server-owned dependency and compiler contract.
- `src/main.rs`, `src/runtime.rs`, `src/administration.rs`: executable and composition root.
- `src/domain/`: business identities and policies, independent Cargo library.
- `src/application/`: use cases and ports, independent Cargo library.
- `src/adapters/`: transport, persistence, MCP, HTTP and telemetry, independent Cargo library.
- `Dockerfile`: production server image from the repository-root build context.
- `../../shared/protocol/`: separately owned versioned wire contract.

## Build and checks

Run from this folder (Rust 1.95.0):

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
cargo build --workspace --locked
```

The repository-level `../../scripts/verify.sh` integrates all independent service checks and uses one `CARGO_TARGET_DIR` to minimize build-cache duplication. Direct service builds use the service-local `target/` unless the variable is provided. Avoid automatic `cargo clean`.

The server uses one `RDC_ENCRYPTION_KEY` to derive separate local API authentication and authenticated device-metadata encryption keys; signed P-256 device-key proof over Coolify-terminated WSS, with current key approval/revocation in SQLite. Separate client/server mTLS certificates are **not required by WSS**; legacy gRPC remains opt-in and isolated. Browser OIDC/BFF is not yet implemented. Before a live rollout review `../../docs/security.md` and `../../deploy/README.md`. SQLite belongs to server persistence, not a separate application service.
