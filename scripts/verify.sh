#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "$0")/.."

if [[ -n "${RDC_MINGW_BIN:-}" ]]; then
  toolchain_bin="$RDC_MINGW_BIN"
  if command -v cygpath >/dev/null 2>&1; then
    toolchain_bin="$(cygpath -u -- "$toolchain_bin")"
  fi
  export PATH="$toolchain_bin:$PATH"
fi
if rustc -vV | sed -n 's/^host: //p' | grep -Eq 'windows-gnu$'; then
  for tool in gcc as dlltool; do
    if ! command -v "$tool" >/dev/null 2>&1; then
      echo "Missing GNU host build tool: $tool. Put an approved complete MinGW bin directory on PATH or set RDC_MINGW_BIN. No global installation is performed." >&2
      exit 1
    fi
  done
fi
if [[ "$(bun --version)" != "1.4.2" ]]; then
  echo "The quality gate requires Bun 1.4.2 (packageManager pin)." >&2
  exit 1
fi
if [[ "$(node --version)" != "v24.19.0" ]]; then
  echo "The quality gate requires Node v24.19.0 (CI tooling pin)." >&2
  exit 1
fi
# B1: once the Vue app exists, its lint/type/FSD/contract/unit/build gates
# are mandatory. Missing sources or generated transport artifacts must fail.
for required in apps/web/package.json contracts/http/openapi.json apps/web/src/shared/api/generated/schema.d.ts; do
  if [[ ! -f "$required" ]]; then
    echo "Missing required B1 application or contract artifact: $required" >&2
    exit 1
  fi
done

bun run check:format
bun run typecheck:quality
bun run test:quality
bun run check:fsd
(
  cd apps/web
  bun run typecheck
  bun run test
  bun run check:api
  bun run build
)
cargo run --locked --quiet -p rdc-architecture-check --
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
cargo build --workspace --locked
cargo run --locked --quiet -p rdc-client -- --version
cargo run --locked --quiet -p rdc-server -- --version
