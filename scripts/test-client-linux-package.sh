#!/usr/bin/env bash
# Run only in a fresh disposable native or explicitly emulated CI environment.
set -Eeuo pipefail
trap 'echo "package lifecycle assertion failed at line $LINENO: $BASH_COMMAND" >&2' ERR

if [[ $# != 4 ]]; then
    echo "usage: $0 deb|rpm|apk PREDECESSOR CANDIDATE PORTABLE" >&2
    exit 2
fi
format=$1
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
    deb|rpm) service=/usr/lib/systemd/system/rdc-client.service ;;
    apk) service=/etc/init.d/rdc-client ;;
    *) echo "unsupported test format: $format" >&2; exit 2 ;;
esac
for path in /usr/bin/rdc-client /var/lib/rdc-client /etc/rdc-client "$service"; do
    if [[ -e "$path" || -L "$path" ]]; then
        echo "refusing to alter existing client state: $path" >&2
        exit 1
    fi
done
if grep -q '^rdc-client:' /etc/passwd /etc/group; then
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
        deb) dpkg-query -W -f='${Version}' rdc-client ;;
        rpm) rpm -q --queryformat '%{VERSION}-%{RELEASE}' rdc-client ;;
        apk)
            apk info -e rdc-client >/dev/null || return 1
            apk info -v | sed -n 's/^rdc-client-\([0-9][^[:space:]]*\)$/\1/p'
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
        deb) dpkg -r rdc-client ;;
        rpm) rpm -e rdc-client ;;
        apk) apk del rdc-client ;;
    esac
}

check_service_disabled() {
    if [[ "$format" == apk ]]; then
        local entry
        for entry in /etc/runlevels/*/rdc-client; do
            if [[ -e "$entry" || -L "$entry" ]]; then
                echo "installation enabled remote execution" >&2
                exit 1
            fi
        done
        [[ ! -e /run/openrc/started/rdc-client ]]
    else
        if systemctl is-enabled --quiet rdc-client.service; then
            echo "installation enabled remote execution" >&2
            exit 1
        fi
        if [[ -d /run/systemd/system ]] && systemctl is-active --quiet rdc-client.service; then
            echo "installation started remote execution" >&2
            exit 1
        fi
    fi
}

check_installed() {
    [[ "$(command -v rdc-client)" == /usr/bin/rdc-client ]]
    cmp -s /usr/bin/rdc-client "$portable"
    rdc-client --self-check
    [[ "$(id -u rdc-client)" != 0 ]]
    [[ "$(stat -c '%U:%G:%a' /var/lib/rdc-client)" == rdc-client:rdc-client:700 ]]
    [[ "$(stat -c '%U:%G:%a' /var/lib/rdc-client/files)" == rdc-client:rdc-client:700 ]]
    [[ "$(stat -c '%U:%G:%a' /etc/rdc-client)" == root:rdc-client:750 ]]
    [[ -f "$service" ]]
    check_service_disabled
}

check_fixture() {
    [[ "$(cat /var/lib/rdc-client/device.key)" == installer-fixture ]]
    [[ "$(stat -c '%U:%G:%a' /var/lib/rdc-client/device.key)" == rdc-client:rdc-client:600 ]]
    [[ "$(cat /etc/rdc-client/device.env)" == installer-config-fixture ]]
    [[ "$(stat -c '%U:%G:%a' /etc/rdc-client/device.env)" == root:rdc-client:640 ]]
    [[ "$(cat /var/lib/rdc-client/files/installer-fixture)" == installer-file-fixture ]]
    [[ "$(id -u rdc-client)" == "$original_uid" ]]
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
[[ ! -e /etc/rdc-client/device.env && ! -e /var/lib/rdc-client/device.key ]]
original_uid=$(id -u rdc-client)

# Deliberately invalid fixture data; never enroll or connect to a real device.
install -m600 -o rdc-client -g rdc-client /dev/null /var/lib/rdc-client/device.key
printf installer-fixture > /var/lib/rdc-client/device.key
install -m640 -o root -g rdc-client /dev/null /etc/rdc-client/device.env
printf installer-config-fixture > /etc/rdc-client/device.env
install -m600 -o rdc-client -g rdc-client /dev/null /var/lib/rdc-client/files/installer-fixture
printf installer-file-fixture > /var/lib/rdc-client/files/installer-fixture

# The predecessor has a synthetic lower package version but the same executable.
# This checks package lifecycle/state preservation, not compatibility with old code.
install_candidate
[[ "$(installed_version)" == "$new_version" ]]
check_installed
check_fixture
install_candidate
[[ "$(installed_version)" == "$new_version" ]]
check_installed
check_fixture
remove_package
[[ ! -e /usr/bin/rdc-client && ! -e "$service" ]]
check_fixture
if [[ "$format" == apk ]]; then
    # apk add of an already-installed version can be a no-op. Prove real reinstall.
    install_candidate
    [[ "$(installed_version)" == "$new_version" ]]
    check_installed
    check_fixture
    remove_package
    [[ ! -e /usr/bin/rdc-client && ! -e "$service" ]]
    check_fixture
fi
echo "$format install, version upgrade, repeat install and removal passed"
