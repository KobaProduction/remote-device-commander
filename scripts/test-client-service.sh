#!/bin/sh
# Exercise the packaged CLI without touching the host service manager.
set -eu
binary=$1
sandbox=$(mktemp -d)
trap 'rm -rf "$sandbox"' EXIT
for manager in systemctl rc-service; do
    cat > "$sandbox/$manager" <<'STUB'
#!/bin/sh
printf '%s %s\n' "${0##*/}" "$*"
exit 3
STUB
    chmod +x "$sandbox/$manager"
done
for action in start stop status; do
    if [ -f /etc/init.d/remote-device-commander ]; then
        expected="rc-service remote-device-commander $action"
    else
        expected="systemctl $action remote-device-commander.service"
    fi
    result=0
    output=$(PATH="$sandbox" "$binary" "$action") || result=$?
    [ "$result" = 3 ] && [ "$output" = "$expected" ] || exit 1
done
if PATH="$sandbox" "$binary" stop unexpected; then exit 1; fi
