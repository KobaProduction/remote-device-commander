#!/usr/bin/env bash
# Independent package admission and installation check; no private key input.
set -euo pipefail

if [[ $# != 3 ]]; then
    echo "usage: $0 VALIDATED_CANDIDATES SIGNED ALPINE_IMAGE" >&2
    exit 2
fi
source_dir=$(realpath -- "$1")
signed=$(realpath -- "$2")
image=$3
# Resolve the pinned index to distinct platform manifests. Pulling different
# architectures under one digest reference collides in Docker’s local store.
index=$(docker buildx imagetools inspect --raw "$image")
public="$signed/rdc-alpine-apk-release.rsa.pub"
fingerprint=$(openssl pkey -pubin -in "$public" -outform DER | sha256sum | cut -d ' ' -f1)
commit=$(jq -er .commit "$source_dir/catalog.json")
version=$(jq -er .version "$source_dir/catalog.json")
grep -Fx "public_key_sha256=$fingerprint" "$signed/signing-info"
grep -Fx "commit=$commit" "$signed/signing-info"
grep -Fx "version=$version" "$signed/signing-info"
files=(rdc-alpine-apk-release.rsa.pub signing-info)

for spec in \
    x86_64-unknown-linux-musl:linux/amd64 \
    aarch64-unknown-linux-musl:linux/arm64 \
    armv7-unknown-linux-musleabihf:linux/arm/v7; do
    target=${spec%%:*}
    platform=${spec#*:}
    architecture=${platform#linux/}
    variant=""
    if [[ "$architecture" == */* ]]; then
        variant=${architecture#*/}
        architecture=${architecture%%/*}
    fi
    digest=$(jq -er --arg arch "$architecture" --arg variant "$variant" '
        [.manifests[] | select(.platform.os == "linux" and
            .platform.architecture == $arch and
            ($variant == "" or .platform.variant == $variant)) | .digest]
        | select(length == 1) | .[0] | select(test("^sha256:[0-9a-f]{64}$"))
    ' <<< "$index")
    platform_image="${image%@*}@$digest"
    name="remote-device-commander-$target"
    grep -Fx "apk_version=${version%%+*}-r0" "$signed/$target/$name.apk-info"
    docker run --rm --platform "$platform" \
        --mount "type=bind,source=$source_dir/$target,target=/candidate,readonly" \
        --mount "type=bind,source=$signed/$target,target=/signed,readonly" \
        --mount "type=bind,source=$public,target=/release-key.pub,readonly" \
        "$platform_image" /bin/sh -eu -c '
            package="/signed/$1.apk"
            if apk verify "$package"; then
                echo "Package unexpectedly accepted without the release key" >&2
                exit 1
            fi
            install -m644 /release-key.pub /etc/apk/keys/rdc-alpine-apk-release.rsa.pub
            apk verify "$package"
            apk add --no-cache "$package"
            test "$(command -v remote-device-commander)" = /usr/bin/remote-device-commander
            cmp -s /usr/bin/remote-device-commander "/candidate/$1"
            remote-device-commander --self-check
            grep -Fx "command_user=\"root:root\"" /etc/init.d/remote-device-commander
            test "$(stat -c "%U:%G:%a" /var/lib/remote-device-commander)" = root:root:700
            test ! -e /var/lib/remote-device-commander/device.key
            test ! -e /run/openrc/started/remote-device-commander
            # Fresh installation enables the service for the next boot but
            # must not start or enroll it during the package transaction.
            test -L /etc/runlevels/default/remote-device-commander
            test "$(readlink -f /etc/runlevels/default/remote-device-commander)" = /etc/init.d/remote-device-commander
            install -m600 -o root -g root /dev/null /var/lib/remote-device-commander/device.key
            printf synthetic-signing-fixture > /var/lib/remote-device-commander/device.key
            test -x /usr/bin/remote-device-commander
            apk del remote-device-commander
            test ! -e /usr/bin/remote-device-commander
            test "$(cat /var/lib/remote-device-commander/device.key)" = synthetic-signing-fixture
        ' sh "$name"
    printf 'Verified signature, install, exact payload, self-check and removal: %s\n' "$target"
    files+=("$target/$name.apk" "$target/$name.apk-info")
done

printf 'signature_verification=passed\nunknown_key_rejection=passed\ninstalled_payload_identity=passed\ninstall_self_check_remove=passed\nx86_64_execution=native\narm64_execution=emulated\narmv7_execution=emulated\n' > "$signed/verification-info"
files+=(verification-info)
(
    cd "$signed"
    sha256sum "${files[@]}" > SHA256SUMS
    sha256sum -c SHA256SUMS
    # Fail on any extra file, including accidentally staged private material.
    [[ "$(find . -type f | wc -l)" -eq "$((${#files[@]} + 1))" ]]
    [[ -z "$(find . -type l -print -quit)" ]]
)
