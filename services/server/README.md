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

## MCP guidance

The [startup instruction](src/adapters/src/guidance.rs) and
[developer guide](src/adapters/src/guidance.md) are bundled at build time.
Rebuild the server to change them. The agent reads account preferences on each
guidance call. Editing them in the signed-in cabinet requires no rebuild.
See [MCP requests and responses](../../docs/mcp-compatibility.md#agent-guidance)
and [browser-only settings](../../docs/http-api.md#agent-guidance).

## Build and checks

Run from this folder (Rust 1.95.0):

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
cargo build --workspace --locked
```

The repository-level `../../scripts/verify.sh` integrates all independent service checks without overriding Cargo target or intermediate build directories. Both the gate and direct service builds respect native configuration and host-managed caches. Avoid automatic `cargo clean`.

The server uses one `RDC_ENCRYPTION_KEY` to derive separate local API authentication and authenticated device-metadata encryption keys; signed P-256 device-key proof over Coolify-terminated WSS, with current key approval/revocation in SQLite. Separate client/server mTLS certificates are **not required by WSS**; legacy gRPC remains opt-in and isolated. A conditional browser OIDC/BFF adapter now exists in local source: external OIDC Discovery, Authorization Code + PKCE S256, state/nonce, verified ID token, server-held opaque session cookie and CSRF protection. It is **not deployed or provider-accepted**. The optional OIDC provider is configured from `OIDC_ISSUER_URL` and `OIDC_CLIENT_ID` on the server resource; `SERVICE_URL_SERVER` is the validated Coolify-managed HTTPS origin. The BFF requests only `openid`; no ENV scopes, client secret, administrative ZITADEL token or custom identity file is required. Login, logout and authorized inventory reads are implemented; provider-role administration, third-party MCP OAuth and real browser acceptance are not yet complete. Before a live rollout review `../../docs/security.md` and `../../deploy/README.md`. SQLite belongs to server persistence, not a separate application service.
