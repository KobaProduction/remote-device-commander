#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "$0")/.."

cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
cargo build --workspace --locked
cargo run --locked --quiet -p rdc-client -- --version
cargo run --locked --quiet -p rdc-server -- --version
