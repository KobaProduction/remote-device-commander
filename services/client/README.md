# RDC Client

Independent Rust Cargo workspace for the remote-device connector.

## Layout

- `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`: client-specific dependencies and toolchain.
- `src/main.rs`, `src/device_run.rs`: binary entrypoint and runtime composition.
- `src/domain/`: device, process and file invariants; separate Cargo library.
- `src/application/`: use cases and typed ports; separate Cargo library.
- `src/adapters/`: platform and transport implementations; separate Cargo library.
- `Dockerfile`: optional isolated Linux test-device image. The normal client runs natively on Windows/Linux.
- `../../shared/protocol/`: separately owned versioned wire messages.

## Build and checks

Run from this folder:

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
cargo build --workspace --locked
cargo check --locked -p rdc-client --no-default-features --features wss
```

Full integrated checks live in `../../scripts/verify.sh`; it shares a single root compilation cache, while a direct service build may use `services/client/target/`. Native WSS installation requires an approved P-256 private key (`--client-key`) and a valid Coolify HTTPS origin. No device certificate is required; `--ca-cert` is an optional isolated/private edge TLS trust override. The device HTTP/MCP proxy remains disabled unless started with `--enable-http-proxy`.

The Rust client makes outbound connections to RDC Server; it does not need an inbound listener. Check `../../docs/platforms.md` and `../../docs/data-channel.md` before shipping a platform build.
