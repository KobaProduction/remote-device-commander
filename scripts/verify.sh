#!/usr/bin/env bash
set -euo pipefail

repository_root="$(cd -- "$(dirname -- "$0")/.." && pwd)"
cd -- "$repository_root"

# All independent Rust workspaces share one disposable development build cache.
# Never run cargo clean automatically; a separate reset requires operator approval.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$repository_root/target}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}"

if [[ -n "${RDC_MINGW_BIN:-}" ]]; then
  toolchain_bin="$RDC_MINGW_BIN"
  if command -v cygpath >/dev/null 2>&1; then
    toolchain_bin="$(cygpath -u -- "$toolchain_bin")"
  fi
  export PATH="$toolchain_bin:$PATH"
fi
if (cd services/server && rustc -vV) | sed -n 's/^host: //p' | grep -Eq 'windows-gnu$'; then
  for tool in gcc as dlltool; do
    if ! command -v "$tool" >/dev/null 2>&1; then
      echo "Missing GNU host build tool: $tool. Put an approved complete MinGW bin directory on PATH or set RDC_MINGW_BIN." >&2
      exit 1
    fi
  done
fi

bun_version="$(bun --version)"
if [[ ! "$bun_version" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]] ||
   (( BASH_REMATCH[1] < 1 || (BASH_REMATCH[1] == 1 && BASH_REMATCH[2] < 4) )); then
  echo "The quality gate requires Bun >= 1.4.0 (found: $bun_version)." >&2
  exit 1
fi
if [[ "$(node --version)" != "v24.19.0" ]]; then
  echo "The quality gate requires Node v24.19.0." >&2
  exit 1
fi

# Coolify 4.7.5 must receive fully materialized services/volumes, not `extends`.
# This check is daemon-free and prevents a silent parser regression on push.
node scripts/render-coolify-compose.mjs --check

# POSIX downloader and GitHub publication fixtures run on the Linux build host.
# Windows target/package tests remain in the native artifact matrix.
if [[ "$(uname -s)" == Linux ]]; then
  node --test scripts/test-client-release.mjs scripts/test-client-launcher.mjs scripts/test-client-publication.mjs
fi

for required in \
  services/frontend/package.json \
  services/frontend/bun.lock \
  services/client/Cargo.lock \
  services/server/Cargo.lock \
  shared/contracts/http/openapi.json \
  services/frontend/src/shared/api/generated/schema.d.ts; do
  if [[ ! -f "$required" ]]; then
    echo "Missing required application/contract artifact: $required" >&2
    exit 1
  fi
done

(
  cd services/frontend
  bun run check:format
  bun run typecheck:quality
  bun run test:quality
  bun run check:fsd
  bun run typecheck
  bun run test
  bun run check:api
  bun run build
)

(cd tools/architecture-check && cargo run --locked --quiet --)
for manifest in \
  services/server/Cargo.toml \
  services/client/Cargo.toml \
  shared/protocol/wire/Cargo.toml \
  tools/architecture-check/Cargo.toml; do
  (
    cd "$(dirname "$repository_root/$manifest")"
    cargo fmt --all -- --check
    cargo check --workspace --all-targets --locked
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --all-targets --locked
    cargo build --workspace --locked
  )
done

# Verify the exact binaries already produced by the two service workspaces.
target_root="$(cd services/server && cargo metadata --locked --no-deps --format-version 1 | node -p 'JSON.parse(require("fs").readFileSync(0, "utf8")).target_directory')"
if command -v cygpath >/dev/null 2>&1; then
  target_root="$(cygpath -u -- "$target_root")"
fi
if [[ -n "${CARGO_BUILD_TARGET:-}" ]]; then
  target_root="$target_root/$CARGO_BUILD_TARGET"
fi
case "${OSTYPE:-}" in
  msys*|cygwin*|win32*) binary_extension=.exe ;;
  *) binary_extension= ;;
esac
for binary in rdc-client rdc-server; do
  executable="$target_root/debug/$binary$binary_extension"
  if [[ ! -f "$executable" ]]; then
    echo "Missing built executable: $executable" >&2
    exit 1
  fi
  "$executable" --version
done

# Pairing semantics cross the real native client, browser API and signed WSS.
# Run this profile after the native binaries exist, rather than silently
# leaving the ignored integration cases outside the Linux quality gate.
if [[ "$(uname -s)" == Linux ]]; then
  (
    cd services/server
    RDC_E2E_CLIENT_BINARY="$target_root/debug/rdc-client$binary_extension" \
      cargo test --locked -p rdc-server-adapters --test portable_pairing -- --ignored --test-threads=1
  )
fi
