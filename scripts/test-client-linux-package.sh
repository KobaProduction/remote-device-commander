#!/usr/bin/env bash
# Run only in a fresh disposable native or explicitly emulated CI environment.
set -Eeuo pipefail
trap 'echo "package lifecycle assertion failed at line $LINENO: $BASH_COMMAND" >&2' ERR

if [[ $# != 4 && $# != 5 ]]; then
    echo "usage: $0 deb|rpm|apk PREDECESSOR CANDIDATE PORTABLE [--booted-systemd]" >&2
    exit 2
fi
format=$1
booted_systemd=false
if [[ $# == 5 ]]; then
    [[ "$5" == --booted-systemd ]]
    if [[ "$format" == apk || "$(cat /proc/1/comm)" != systemd || ! -d /run/systemd/system ]]; then
        echo "booted-systemd acceptance requires a disposable systemd guest" >&2
        exit 2
    fi
    booted_systemd=true
fi
# Alpine BusyBox realpath does not recognize the GNU end-of-options marker.
# CI supplies absolute paths; reject option-like or relative inputs explicitly.
for input in "$2" "$3" "$4"; do
    [[ "$input" == /* ]]
done
predecessor=$(realpath "$2")
candidate=$(realpath "$3")
portable=$(realpath "$4")
[[ $EUID == 0 ]]
case "$format" in
    deb|rpm) service=/usr/lib/systemd/system/remote-device-commander.service ;;
    apk) service=/etc/init.d/remote-device-commander ;;
    *) echo "unsupported test format: $format" >&2; exit 2 ;;
esac
for path in /usr/bin/remote-device-commander /var/lib/remote-device-commander "$service"; do
    if [[ -e "$path" || -L "$path" ]]; then
        echo "refusing to alter existing client state: $path" >&2
        exit 1
    fi
done
if grep -q '^remote-device-commander:' /etc/passwd /etc/group; then
    echo "refusing to alter an existing client account" >&2
    exit 1
fi

package_version() {
    case "$format" in
        deb) dpkg-deb -f "$1" Version ;;
        rpm) rpm -qp --queryformat '%{VERSION}-%{RELEASE}' "$1" ;;
        apk) sed -n 's/^apk_version=//p' "${1%.apk}.apk-info" ;;
    esac
}

installed_version() {
    case "$format" in
        deb) dpkg-query -W -f='${Version}' remote-device-commander ;;
        rpm) rpm -q --queryformat '%{VERSION}-%{RELEASE}' remote-device-commander ;;
        apk)
            apk info -e remote-device-commander >/dev/null || return 1
            apk info -v | sed -n 's/^remote-device-commander-\([0-9][^[:space:]]*\)$/\1/p'
            ;;
    esac
}

install_first() {
    case "$format" in
        deb) apt-get -y --no-install-recommends install "$predecessor" ;;
        rpm) dnf -y install "$predecessor" ;;
        apk) apk add --no-cache "$predecessor" ;;
    esac
}

install_candidate() {
    case "$format" in
        deb) dpkg -i "$candidate" ;;
        rpm) rpm -U --replacepkgs "$candidate" ;;
        apk) apk add --no-cache --upgrade "$candidate" ;;
    esac
}

remove_package() {
    case "$format" in
        deb) dpkg -r remote-device-commander ;;
        rpm) rpm -e remote-device-commander ;;
        apk) apk del remote-device-commander ;;
    esac
}

check_service_disabled() {
    if [[ "$format" == apk ]]; then
        local entry
        for entry in /etc/runlevels/*/remote-device-commander; do
            if [[ -e "$entry" || -L "$entry" ]]; then
                echo "installation enabled remote execution" >&2
                exit 1
            fi
        done
        [[ ! -e /run/openrc/started/remote-device-commander ]]
    else
        if systemctl is-enabled --quiet remote-device-commander.service; then
            echo "installation enabled remote execution" >&2
            exit 1
        fi
        if [[ -d /run/systemd/system ]] && systemctl is-active --quiet remote-device-commander.service; then
            echo "installation started remote execution" >&2
            exit 1
        fi
    fi
}

check_installed() {
    [[ "$(command -v remote-device-commander)" == /usr/bin/remote-device-commander ]]
    [[ -x /usr/bin/remote-device-commander ]]
    cmp -s /usr/bin/remote-device-commander "$portable"
    remote-device-commander --self-check
    if [[ "$format" == apk ]]; then
        grep -Fx 'command_user="root:root"' "$service"
    else
        grep -Fx 'User=root' "$service"
        grep -Fx 'Group=root' "$service"
        ! grep -Eq '^NoNewPrivileges=(true|yes|1)$' "$service"
    fi
    grep -Eq -- '--file-root /([[:space:]"]|$)' "$service"
    [[ "$(stat -c '%U:%G:%a' /var/lib/remote-device-commander)" == root:root:700 ]]
    [[ "$(stat -c '%U:%G:%a' /var/lib/remote-device-commander/files)" == root:root:700 ]]
    [[ -f "$service" ]]
    check_service_disabled
}

check_fixture() {
    [[ "$(sha256sum /var/lib/remote-device-commander/device.json | cut -d ' ' -f1)" == "$original_profile_hash" ]]
    [[ "$(stat -c '%U:%G:%a' /var/lib/remote-device-commander/device.json)" == root:root:600 ]]
    [[ ! -e /var/lib/remote-device-commander/device.key && ! -e /var/lib/remote-device-commander/device.csr ]]
    [[ "$(cat /var/lib/remote-device-commander/files/installer-fixture)" == installer-file-fixture ]]
    [[ $original_uid == 0 ]]
}

# Root is the installed service's actual OS identity.
# This is an offline profile check, not a booted init-system test.
run_as_client() {
    [[ $EUID == 0 ]]
    /bin/sh -c "$1"
}

check_service_profile() {
    run_as_client 'cd /var/lib/remote-device-commander/files && exec /usr/bin/remote-device-commander --init --data-dir /var/lib/remote-device-commander --config /var/lib/remote-device-commander/device.json --file-root /'
    check_fixture
}

# The optional booted test is only run against this script's own fixture.
# Its endpoint is the reserved fixture.invalid origin, never a real enrollment.
check_running_systemd() {
    local pid
    # Explicit returns also protect assertions inside command substitution,
    # where Bash does not necessarily inherit errexit.
    systemctl is-active --quiet remote-device-commander.service || return 1
    pid=$(systemctl show -p MainPID --value remote-device-commander.service) || return 1
    [[ "$pid" =~ ^[0-9]+$ && "$pid" -gt 1 ]] || return 1
    [[ "$(awk '/^Uid:/ {print $2}' "/proc/$pid/status")" == "$original_uid" ]] || return 1
    [[ "$(awk '/^NoNewPrivs:/ {print $2}' "/proc/$pid/status")" == 0 ]] || return 1
    [[ "$(readlink -f "/proc/$pid/cwd")" == /var/lib/remote-device-commander/files ]] || return 1
    [[ "$(readlink -f "/proc/$pid/exe")" == /usr/bin/remote-device-commander ]] || return 1
    printf '%s\n' "$pid"
}

check_booted_systemd() {
    local first second third
    install_candidate
    [[ "$(installed_version)" == "$new_version" ]]
    check_installed
    check_service_profile
    systemd-analyze verify "$service"
    systemctl enable remote-device-commander.service
    systemctl start remote-device-commander.service
    sleep 2
    first=$(check_running_systemd)
    journalctl -u remote-device-commander.service --no-pager -o cat | grep -F '[config] Server: wss://fixture.invalid/device/v1/connect'
    if journalctl -u remote-device-commander.service --no-pager -o cat | grep -E 'Verification code:|#confirm='; then
        echo "daemon must not emit a pairing code" >&2
        exit 1
    fi
    systemctl restart remote-device-commander.service
    sleep 2
    second=$(check_running_systemd)
    [[ "$first" != "$second" && ! -d "/proc/$first" ]]
    check_fixture
    remote-device-commander stop
    if systemctl is-active --quiet remote-device-commander.service; then exit 1; fi
    [[ ! -d "/proc/$second" ]]
    echo "PASS booted systemd start/restart/stop and unchanged identity"
    remote-device-commander start
    sleep 2
    third=$(check_running_systemd)
    remove_package
    if systemctl is-active --quiet remote-device-commander.service; then exit 1; fi
    [[ ! -d "/proc/$third" && ! -e /usr/bin/remote-device-commander && ! -e "$service" ]]
    [[ ! -L /etc/systemd/system/multi-user.target.wants/remote-device-commander.service ]]
    check_fixture
    echo "PASS active-service removal stops/disables it and preserves user state"
}

if installed_version >/dev/null 2>&1; then
    echo "refusing to alter an existing package registration" >&2
    exit 1
fi
old_version=$(package_version "$predecessor")
new_version=$(package_version "$candidate")
[[ -n "$old_version" && -n "$new_version" && "$old_version" != "$new_version" ]]
case "$format" in
    deb) dpkg --compare-versions "$old_version" lt "$new_version" ;;
    apk) [[ "$(apk version -t "$old_version" "$new_version")" == '<' ]] ;;
esac
install_first
[[ "$(installed_version)" == "$old_version" ]]
check_installed
[[ ! -e /var/lib/remote-device-commander/device.key && ! -e /var/lib/remote-device-commander/device.json ]]
original_uid=0
if "$booted_systemd"; then
    systemctl start remote-device-commander.service
    check_service_disabled
    [[ ! -e /var/lib/remote-device-commander/device.json && ! -e /var/lib/remote-device-commander/device.key ]]
    echo "PASS unprepared systemd start does not generate an identity"
fi

# Real native identity creation is explicitly requested, offline, as the
# root service identity. The package itself must not have created any identity.
run_as_client 'umask 077; cd /var/lib/remote-device-commander/files && exec /usr/bin/remote-device-commander --init --data-dir /var/lib/remote-device-commander --file-root /var/lib/remote-device-commander/files --server https://fixture.invalid'
original_profile_hash=$(sha256sum /var/lib/remote-device-commander/device.json | cut -d ' ' -f1)

# Preserve user files through same-name upgrades and removal.
install -m600 -o root -g root /dev/null /var/lib/remote-device-commander/files/installer-fixture
printf installer-file-fixture > /var/lib/remote-device-commander/files/installer-fixture

# The predecessor has a synthetic lower package version but the same executable.
# This checks package lifecycle/state preservation, not compatibility with old code.
install_candidate
[[ "$(installed_version)" == "$new_version" ]]
check_installed
check_service_profile
install_candidate
[[ "$(installed_version)" == "$new_version" ]]
check_installed
check_service_profile
remove_package
[[ ! -e /usr/bin/remote-device-commander && ! -e "$service" ]]
check_fixture
if [[ "$format" == apk ]]; then
    # apk add of an already-installed version can be a no-op. Prove real reinstall.
    install_candidate
    [[ "$(installed_version)" == "$new_version" ]]
    check_installed
    check_service_profile
    remove_package
    [[ ! -e /usr/bin/remote-device-commander && ! -e "$service" ]]
    check_fixture
fi
if "$booted_systemd"; then
    check_booted_systemd
fi
echo "$format install, version upgrade, repeat install, native service profile reuse and removal passed"
