#!/bin/sh
# RDC release launcher. Defaults: Stable, temporary Portable, caller privileges.
# Parse the complete function before executing any downloaded payload.
rdc_connect() (
    set -eu
    umask 077
    log() { printf '[rdc] %s\n' "$*" >&2; }
    fail() { printf '[rdc] ERROR: %s\n' "$*" >&2; exit 1; }
    log 'Starting launcher...'
    channel=
    mode=
    server=https://remote-device-commander.koba.nexus
    proxy=false
    verbose=false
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
            --verbose) verbose=true ;;
            --file-root)
                [ "$#" -ge 2 ] && [ -n "$2" ] || fail '--file-root requires a path.'
                file_root=$2; shift ;;
            -h|--help)
                printf '%s\n' 'Usage: connect.sh [--stable | --nightly] [--portable | --install] [--server HTTPS_ORIGIN]' \
                    'Defaults: Stable, temporary Portable (no installation).' \
                    'Install: root required; native package only. Pair and start the service explicitly.' \
                    'Portable only: --enable-http-proxy, --file-root PATH, --verbose.'
                exit 0 ;;
            *) fail "Unknown launcher argument: $1 (see --help)." ;;
        esac
        shift
    done
    channel=${channel:-stable}
    mode=${mode:-portable}
    log "Channel: $channel; mode: $mode"
    log 'Checking platform and required tools...'
    for tool in curl sha256sum grep sed awk wc tr mktemp date; do
        command -v "$tool" >/dev/null || fail "Required tool missing: $tool"
    done
    printf '%s\n' "$server" | grep -Eq '^https://([A-Za-z0-9.-]+|\[[0-9A-Fa-f:]+\])(:[0-9]+)?/?$' ||
        fail 'Expected an HTTPS server origin.'
    log "Server: $server"
    case "$(uname -s):$(uname -m)" in
        Linux:x86_64|Linux:amd64) target=x86_64-unknown-linux-musl ;;
        Linux:aarch64|Linux:arm64) target=aarch64-unknown-linux-musl ;;
        Linux:armv7l|Linux:armv7) target=armv7-unknown-linux-musleabihf ;;
        *) fail 'Unsupported platform. See RDC downloads.' ;;
    esac
    log "Architecture: $target"
    suffix=
    if [ "$mode" = install ]; then
        [ "$proxy" = false ] && [ "$verbose" = false ] && [ -z "$file_root" ] ||
            fail 'Proxy, verbose and file-root launch options are portable-only.'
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
    [ -z "$suffix" ] || log "Selected native package format: $suffix"
    log 'Creating private temporary download directory...'
    dir=$(mktemp -d "${TMPDIR:-/tmp}/rdc-portable.XXXXXXXX") ||
        fail 'Unable to create temporary download directory.'
    child=
    # Invoked by the EXIT trap.
    # shellcheck disable=SC2329
    cleanup() {
        log "Removing temporary files: $dir"
        rm -rf -- "$dir" || log "WARNING: Temporary cleanup failed: $dir"
    }
    trap cleanup EXIT
    download() {
        curl -fL --progress-bar --show-error --proto '=https' --proto-redir '=https' \
            --connect-timeout 15 --max-time 300 --retry 2 --retry-max-time 360 "$@"
    }
    # Called by the signal traps below, not by a direct function call.
    # shellcheck disable=SC2329
    stop() {
        log "Stopping launcher (signal exit $1)..."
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
    log "Resolving $label release from GitHub..."
    download -H 'Cache-Control: no-cache' -o "$dir/latest.txt" "$pointer" ||
        fail "$label release unavailable (pointer download failed). Select --nightly explicitly for development builds; no automatic fallback."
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
    log "Selected release: $prefix"
    log 'Downloading SHA256SUMS...'
    download -o "$dir/SHA256SUMS" "$assets/$prefix-SHA256SUMS" ||
        fail 'SHA256SUMS download failed.'
    # Admit exactly one selected asset; absent signed APKs are never substituted.
    awk -v file="$name" '$2 == file && NF == 2 && length($1) == 64 && $1 !~ /[^0-9a-f]/ { print }' "$dir/SHA256SUMS" > "$dir/selected.sha256"
    [ "$(wc -l < "$dir/selected.sha256" | tr -d ' ')" = 1 ] ||
        fail "$label asset unavailable for $target$suffix. No substitute will be installed."
    log "Downloading client: $name"
    download -o "$dir/$name" "$assets/$name" || fail "Client download failed: $name"
    log 'Verifying SHA-256...'
    (cd "$dir" && sha256sum -c selected.sha256) || fail 'SHA-256 verification failed. Refusing to run or install.'
    log 'SHA-256 verified.'
    printf 'RDC %s — %s, %s\n' "$label" "$prefix" "$mode"
    if [ "$mode" = install ]; then
        log "Installing verified $suffix package (existing identity is retained)..."
        case "$suffix" in
            .deb)
                if command -v dpkg-query >/dev/null 2>&1 &&
                    [ "$(dpkg-query -W -f='${Status}' rdc-client 2>/dev/null)" = 'install ok installed' ]; then
                    # Replace only the explicitly renamed package, without permitting apt to remove unrelated packages.
                    dpkg -i "$dir/$name" || fail 'DEB migration failed (see dpkg output).'
                else
                    apt-get install -y --no-install-recommends --no-remove "$dir/$name" ||
                        fail 'DEB installation failed (see package manager output).'
                fi ;;
            .rpm) rpm -U --replacepkgs "$dir/$name" ||
                    fail 'RPM installation failed (see package manager output).' ;;
            .apk)
                log 'Verifying trusted APK signature...'
                apk verify "$dir/$name" ||
                    fail 'APK signature not trusted. Provision the approved RDC Alpine public key first.'
                apk add "$dir/$name" || fail 'APK installation failed (see package manager output).' ;;
        esac
        printf '%s\n' 'Package installed. Existing profile retained; service not started.' \
            'For a new device, run as root and approve its browser pairing:' \
            '  cd /var/lib/rdc-client/files'
        printf '  /usr/bin/rdc-client --data-dir /var/lib/rdc-client --file-root /var/lib/rdc-client/files --server %s --once\n' "$server"
        printf '%s\n' 'After approval, stop the foreground client before starting the service.' \
            'Package: remote-device-commander. Run as root:' \
            '  remote-device-commander start' '  remote-device-commander stop' \
            'Stopping preserves registration. Removing the package requests permanent revocation.' \
            'To start automatically on boot:'
        if [ "$suffix" = .apk ]; then
            printf '%s\n' '  rc-update add rdc-client default' '  rc-service rdc-client start'
        else
            printf '%s\n' '  systemctl enable --now rdc-client.service'
        fi
        exit 0
    fi
    chmod 700 "$dir/$name" || fail 'Cannot make client executable.'
    log 'Running native self-check...'
    "$dir/$name" --self-check || fail 'Native self-check failed. Check platform and permissions.'
    mv "$dir/$name" "$dir/rdc-client" || fail 'Unable to prepare client executable.'
    log 'Starting portable client; follow its pairing instructions.'
    printf 'Temporary profile: %s\n' "$dir"
    set -- --portable --temporary --server "$server"
    if [ "$proxy" = true ]; then set -- "$@" --enable-http-proxy; fi
    if [ "$verbose" = true ]; then set -- "$@" --verbose; fi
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
    log "Client exited (status $status)."
    exit "$status"
)
rdc_connect "$@"
