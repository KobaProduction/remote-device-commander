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
cargo check --locked -p remote-device-commander --no-default-features --features wss
```

Full integrated checks live in `../../scripts/verify.sh`; it respects native Cargo configuration and host-managed caches, as do direct service builds. See [installation and removal](../../docs/installation.md) for user setup.
The Linux package installs the service before registration. Run
`sudo remote-device-commander register`, approve the private link and then
run `sudo remote-device-commander start`. The client generates its own P-256
key. Only operator-provisioned identities require `--client-key`.
No device certificate is required. `--ca-cert` selects a trusted test CA.
The device HTTP/MCP proxy stays disabled unless started with `--enable-http-proxy`.

The Rust client makes outbound connections to RDC Server; it does not need an inbound listener. Check `../../docs/platforms.md` and `../../docs/data-channel.md` before shipping a platform build.
