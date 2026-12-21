#!/usr/bin/env bash
# Called only by the protected Alpine signing job. All builder images are
# provisioned before the release secret becomes available.
# Do not trace any expansion in this protected step.
set +x
set -euo pipefail

if [[ $# != 2 ]]; then
    echo "usage: $0 VALIDATED_CANDIDATES OUTPUT" >&2
    exit 2
fi
repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source_dir=$(realpath -- "$1")
output=$(realpath -m -- "$2")
[[ ! -e "$output" && ! -L "$output" ]]
[[ -n "${RDC_ALPINE_APK_SIGNING_KEY:-}" ]] || {
    echo 'Required release environment secret is missing' >&2
    exit 1
}
expected=${EXPECTED_PUBLIC_KEY_SHA256:-}
[[ -z "$expected" || "$expected" =~ ^[0-9a-f]{64}$ ]] || {
    echo 'Expected public-key SHA256 must be lowercase hexadecimal' >&2
    exit 1
}
version=$(jq -er '.version | select(test("^[0-9]+\\.[0-9]+\\.[0-9]+\\+[0-9a-f]{12}$"))' "$source_dir/catalog.json")
commit=$(jq -er '.commit | select(test("^[0-9a-f]{40}$"))' "$source_dir/catalog.json")

# Never include private material in command arguments, output, or artifacts.
umask 077
key_dir=$(mktemp -d "${RUNNER_TEMP:-/tmp}/rdc-alpine-key.XXXXXXXX")
trap 'rm -rf -- "$key_dir"' EXIT
key="$key_dir/rdc-alpine-apk-release.rsa"
printf '%s\n' "$RDC_ALPINE_APK_SIGNING_KEY" | tr -d '\r' > "$key"
unset RDC_ALPINE_APK_SIGNING_KEY
if ! openssl rsa -in "$key" -check -noout </dev/null >/dev/null 2>&1; then
    echo 'Release secret is not a valid unencrypted RSA private key' >&2
    exit 1
fi
openssl rsa -in "$key" -pubout -out "$key.pub" </dev/null 2>/dev/null
if ! openssl pkey -pubin -in "$key.pub" -text -noout |
    grep -Fx 'Public-Key: (4096 bit)' >/dev/null; then
    echo 'Expected the approved RSA-4096 release key' >&2
    exit 1
fi
fingerprint=$(openssl pkey -pubin -in "$key.pub" -outform DER | sha256sum | cut -d ' ' -f1)
match=not_confirmed
if [[ -n "$expected" ]]; then
    [[ "$fingerprint" == "$expected" ]] || {
        echo 'Release key does not match the expected public fingerprint' >&2
        exit 1
    }
    match=confirmed
fi
printf 'Alpine release public-key SHA256: %s\n' "$fingerprint"

umask 022
mkdir -p "$output"
install -m644 "$key.pub" "$output/rdc-alpine-apk-release.rsa.pub"
for spec in \
    x86_64-unknown-linux-musl:amd64:linux/amd64 \
    aarch64-unknown-linux-musl:arm64:linux/arm64 \
    armv7-unknown-linux-musleabihf:armv7:linux/arm/v7; do
    target=${spec%%:*}
    rest=${spec#*:}
    image_arch=${rest%%:*}
    platform=${rest#*:}
    name="remote-device-commander-$target"
    mkdir "$output/$target"
    printf 'Signing Alpine target: %s (artifact mode %s)\n' \
        "$target" "$(stat -c '%a' "$source_dir/$target/$name")"
    docker run --rm --network none --platform "$platform" \
        --mount "type=bind,source=$repo,target=/repo,readonly" \
        --mount "type=bind,source=$source_dir/$target,target=/candidate,readonly" \
        --mount "type=bind,source=$output/$target,target=/signed" \
        --mount "type=bind,source=$key_dir,target=/signing,readonly" \
        "rdc-apk-signing:$image_arch" /bin/sh -eu -c '
            install -m644 /signing/rdc-alpine-apk-release.rsa.pub /etc/apk/keys/rdc-alpine-apk-release.rsa.pub
            # Actions ZIP artifact downloads do not guarantee executable modes.
            # Restore only the mode of an isolated copy; the verified input stays read-only.
            install -m755 "/candidate/$3" "/tmp/$3"
            sh /repo/scripts/package-client-alpine.sh "$1" "$2" "/tmp/$3" /signed /signing/rdc-alpine-apk-release.rsa --offline
        ' sh "$target" "$version" "$name"
    cmp -s "$output/$target/rdc-alpine-apk-release.rsa.pub" "$output/rdc-alpine-apk-release.rsa.pub"
    # The bundle carries a single public key, not redundant per-target copies.
    rm -- "$output/$target/rdc-alpine-apk-release.rsa.pub"
done
printf 'channel=signed_candidate\ncommit=%s\nversion=%s\npublic_key_sha256=%s\nowner_key_match=%s\n' \
    "$commit" "$version" "$fingerprint" "$match" > "$output/signing-info"
