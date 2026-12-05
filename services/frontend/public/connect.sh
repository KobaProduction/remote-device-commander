#!/bin/sh
# Portable RDC connection to the hosted development instance. No installation.
# The complete function must be parsed before executing any downloaded payload.
rdc_connect() (
    set -eu
    umask 077
    server=https://remote-device-commander.koba.nexus
    if [ "${1:-}" = --server ]; then
        [ "$#" -ge 2 ] || exit 2
        server=$2
        shift 2
    fi
    case "$(uname -s):$(uname -m)" in
        Linux:x86_64|Linux:amd64) target=x86_64-unknown-linux-musl ;;
        Linux:aarch64|Linux:arm64) target=aarch64-unknown-linux-musl ;;
        Linux:armv7l|Linux:armv7) target=armv7-unknown-linux-musleabihf ;;
        *) printf '%s\n' 'Unsupported platform. See RDC downloads.' >&2; exit 1 ;;
    esac
    command -v curl >/dev/null
    command -v sha256sum >/dev/null
    work=$(pwd -P)
    dir="$work/rdc-portable"
    if [ ! -e "$dir" ]; then mkdir -m 700 "$dir"; fi
    [ -d "$dir" ] && [ ! -L "$dir" ] && [ "$(stat -c %u "$dir")" = "$(id -u)" ] || {
        printf '%s\n' 'Unsafe portable directory.' >&2; exit 1;
    }
    chmod 700 "$dir"
    [ ! -L "$dir/rdc-client" ] && { [ ! -e "$dir/rdc-client" ] || [ -f "$dir/rdc-client" ]; }
    # Keep one stable profile next to the executable, without changing cwd.
    tmp=$(mktemp -d "$dir/.download.XXXXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    trap 'exit 129' HUP
    base=https://github.com/KobaProduction/remote-device-commander/releases/download
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 -o "$tmp/latest.txt" "$base/nightly/latest.txt"
    tag=$(sed -n '1p' "$tmp/latest.txt")
    printf '%s\n' "$tag" | grep -Eq '^nightly-[0-9]+\.[0-9]+\.[0-9]+-[0-9a-f]{12}$' || {
        printf '%s\n' 'Invalid nightly release pointer.' >&2; exit 1;
    }
    name="$tag-rdc-client-$target"
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 -o "$tmp/SHA256SUMS" "$base/nightly/$tag-SHA256SUMS"
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 -o "$tmp/$name" "$base/nightly/$name"
    # Check exactly the selected file against the immutable release manifest.
    awk -v file="$name" '$2 == file && NF == 2 && length($1) == 64 && $1 !~ /[^0-9a-f]/ { print }' "$tmp/SHA256SUMS" > "$tmp/selected.sha256"
    [ "$(wc -l < "$tmp/selected.sha256" | tr -d ' ')" = 1 ]
    (cd "$tmp" && sha256sum -c selected.sha256)
    chmod 700 "$tmp/$name"
    "$tmp/$name" --self-check
    # The binary is atomically replaced only after checksum and self-check.
    mv -f "$tmp/$name" "$dir/rdc-client"
    rm -rf "$tmp"
    trap - EXIT
    printf 'RDC %s — %s\n' "$tag" "$target"
    # Restore terminal stdin for the client when invoked through curl | sh.
    if [ -r /dev/tty ] && ( : </dev/tty ) 2>/dev/null; then
        "$dir/rdc-client" --portable --server "$server" "$@" </dev/tty
    else
        "$dir/rdc-client" --portable --server "$server" "$@"
    fi
)
rdc_connect "$@"
