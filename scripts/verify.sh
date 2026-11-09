#!/bin/sh
# Shared local quality gate for the Rust workspace.
set -eu
cd "$(git rev-parse --show-toplevel)"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
cargo build --workspace --locked
cargo run --locked -p rdc-client -- --version
cargo run --locked -p rdc-server -- --version
