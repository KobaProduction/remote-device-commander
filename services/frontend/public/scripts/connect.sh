#!/bin/sh
# RDC release launcher. Defaults: Stable, temporary Portable, caller privileges.
# Parse the complete function before executing any downloaded payload.
rdc_connect() (
    set -eu
    umask 077
    fail() { printf '%s\n' "$*" >&2; exit 1; }
    channel=
    mode=
    server=https://remote-device-commander.koba.nexus
    proxy=false
    file_root=
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --stable|--nightly)
                [ -z "$channel" ] || fail 'Select exactly one release channel.'
                channel=${1#--} ;;
            --portable|--install)
                [ -z "$mode" ] || fail 'Select exactly one connection mode.'
                mode=${1#--} ;;
            --server)
                [ "$#" -ge 2 ] || fail '--server requires HTTPS_ORIGIN.'
                server=$2; shift ;;
            --enable-http-proxy) proxy=true ;;
            --file-root)
                [ "$#" -ge 2 ] && [ -n "$2" ] || fail '--file-root requires a path.'
                file_root=$2; shift ;;
            -h|--help)
                printf '%s\n' 'Usage: connect.sh [--stable | --nightly] [--portable | --install] [--server HTTPS_ORIGIN]' \
                    'Defaults: Stable, temporary Portable (no installation).' \
                    'Install: root required; native package only. Pair and start the service explicitly.' \
                    'Portable only: --enable-http-proxy, --file-root PATH.'
                exit 0 ;;
            *) fail "Unknown launcher argument: $1 (see --help)." ;;
        esac
        shift
    done
    channel=${channel:-stable}
    mode=${mode:-portable}
    printf '%s\n' "$server" | grep -Eq '^https://([A-Za-z0-9.-]+|\[[0-9A-Fa-f:]+\])(:[0-9]+)?/?$' ||
        fail 'Expected an HTTPS server origin.'
    case "$(uname -s):$(uname -m)" in
        Linux:x86_64|Linux:amd64) target=x86_64-unknown-linux-musl ;;
        Linux:aarch64|Linux:arm64) target=aarch64-unknown-linux-musl ;;
        Linux:armv7l|Linux:armv7) target=armv7-unknown-linux-musleabihf ;;
        *) fail 'Unsupported platform. See RDC downloads.' ;;
    esac
    suffix=
    if [ "$mode" = install ]; then
        [ "$proxy" = false ] && [ -z "$file_root" ] ||
            fail 'Proxy and file-root launch options are portable-only.'
        [ "$(id -u)" = 0 ] || fail 'System installation requires root; run with sudo sh or as root.'
        if command -v apk >/dev/null; then
            suffix=.apk
        elif command -v apt-get >/dev/null; then
            suffix=.deb
        elif command -v rpm >/dev/null; then
            [ "$target" != armv7-unknown-linux-musleabihf ] || fail 'ARMv7 RPM is not supported.'
            suffix=.rpm
        else
            fail 'No supported Linux package manager (apk, apt-get or rpm).'
        fi
    fi
    command -v curl >/dev/null
    command -v sha256sum >/dev/null
    dir=$(mktemp -d "${TMPDIR:-/tmp}/rdc-portable.XXXXXXXX")
    child=
    trap 'rm -rf -- "$dir"' EXIT
    # Called by the signal traps below, not by a direct function call.
    # shellcheck disable=SC2329
    stop() {
        if [ -n "$child" ]; then
            kill -TERM "$child" 2>/dev/null || :
            wait "$child" 2>/dev/null || :
        fi
        exit "$1"
    }
    trap 'stop 130' INT
    trap 'stop 143' TERM
    trap 'stop 129' HUP
    base=https://github.com/KobaProduction/remote-device-commander/releases
    if [ "$channel" = stable ]; then
        pointer="$base/latest/download/latest.txt"
        label=Stable
    else
        pointer="$base/download/nightly/latest.txt"
        label=Nightly
    fi
    # Revalidate the mutable pointer and avoid cached redirect responses.
    # All version-qualified asset URLs remain unchanged.
    pointer="$pointer?rdc_refresh=$(date +%s)-$$"
    if ! curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 -H 'Cache-Control: no-cache' -o "$dir/latest.txt" "$pointer"; then
        fail "$label release unavailable. Select --nightly explicitly for development builds; no automatic fallback."
    fi
    prefix=$(sed -n '1p' "$dir/latest.txt")
    printf '%s\n' "$prefix" | grep -Eq "^$channel-[0-9]+\.[0-9]+\.[0-9]+-[0-9a-f]{12}$" ||
        fail "Invalid $label release pointer."
    if [ "$channel" = stable ]; then
        version=${prefix#stable-}
        release=v${version%-*}
    else
        release=nightly
    fi
    assets="$base/download/$release"
    name="$prefix-rdc-client-$target$suffix"
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 -o "$dir/SHA256SUMS" "$assets/$prefix-SHA256SUMS"
    # Admit exactly one selected asset; absent signed APKs are never substituted.
    awk -v file="$name" '$2 == file && NF == 2 && length($1) == 64 && $1 !~ /[^0-9a-f]/ { print }' "$dir/SHA256SUMS" > "$dir/selected.sha256"
    [ "$(wc -l < "$dir/selected.sha256" | tr -d ' ')" = 1 ] ||
        fail "$label asset unavailable for $target$suffix. No substitute will be installed."
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 -o "$dir/$name" "$assets/$name"
    (cd "$dir" && sha256sum -c selected.sha256)
    printf 'RDC %s — %s, %s\n' "$label" "$prefix" "$mode"
    if [ "$mode" = install ]; then
        case "$suffix" in
            .deb) apt-get install -y --no-install-recommends --no-remove "$dir/$name" ;;
            .rpm) rpm -U --replacepkgs "$dir/$name" ;;
            .apk)
                apk verify "$dir/$name" ||
                    fail 'APK signature not trusted. Provision the approved RDC Alpine public key first.'
                apk add "$dir/$name" ;;
        esac
        printf '%s\n' 'Package installed. Existing profile retained; service not started.' \
            'For a new device, run as root and approve its browser pairing:' \
            '  cd /var/lib/rdc-client/files'
        printf '  /usr/bin/rdc-client --data-dir /var/lib/rdc-client --file-root /var/lib/rdc-client/files --server %s --once\n' "$server"
        printf '%s\n' 'After approval, stop the foreground client before starting the service.'
        if [ "$suffix" = .apk ]; then
            printf '%s\n' '  rc-update add rdc-client default' '  rc-service rdc-client start'
        else
            printf '%s\n' '  systemctl enable --now rdc-client.service'
        fi
        exit 0
    fi
    chmod 700 "$dir/$name"
    "$dir/$name" --self-check
    mv "$dir/$name" "$dir/rdc-client"
    printf 'Temporary profile: %s\n' "$dir"
    set -- --portable --temporary --server "$server"
    if [ "$proxy" = true ]; then set -- "$@" --enable-http-proxy; fi
    if [ -n "$file_root" ]; then set -- "$@" --file-root "$file_root"; fi
    if [ -r /dev/tty ] && ( : </dev/tty ) 2>/dev/null; then
        "$dir/rdc-client" "$@" </dev/tty &
    else
        "$dir/rdc-client" "$@" </dev/null &
    fi
    child=$!
    status=0
    wait "$child" || status=$?
    child=
    exit "$status"
)
rdc_connect "$@"
