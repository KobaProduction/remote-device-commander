#!/bin/sh
# Run with abuild/build-base in an isolated Alpine rootfs of the target ISA.
# The caller supplies its signing key; never generate or export a release key here.
set -eu
if [ "$#" != 5 ] && [ "$#" != 6 ]; then
    echo "usage: $0 TARGET VERSION BINARY OUT SIGNING_KEY [--offline]" >&2
    exit 2
fi
case "${6:-}" in
    "") install_dependencies=yes ;;
    --offline) install_dependencies=no ;;
    *) echo "unsupported packaging option" >&2; exit 2 ;;
esac
target=$1
version=$2
binary=$(realpath "$3")
output=$(realpath -m "$4")
signing_key=$(realpath "$5")
repo=$(cd "$(dirname "$0")/.." && pwd)
case "$target" in
    x86_64-unknown-linux-musl) arch=x86_64 ;;
    aarch64-unknown-linux-musl) arch=aarch64 ;;
    armv7-unknown-linux-musleabihf) arch=armv7 ;;
    *) echo "unsupported Alpine target: $target" >&2; exit 2 ;;
esac
[ "$(apk --print-arch)" = "$arch" ]
# APK numeric versions are immutable releases; +COMMIT remains build evidence.
printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(\+[0-9A-Za-z.]+)?$'
pkgver=${version%%+*}
[ -f "$signing_key" ] && [ -f "$signing_key.pub" ]
for tool in abuild apk bash readelf openssl; do command -v "$tool" >/dev/null; done
mkdir -p "$output"
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
# Reuse the common ELF/ABI/static-linking admission, not a second compilation.
bash "$repo/scripts/package-client-linux.sh" "$target" "$version" "$binary" "$stage/validated" portable
name="remote-device-commander-$target"
recipe="$stage/source/remote-device-commander"
mkdir -p "$recipe"
install -m755 "$stage/validated/$name" "$recipe/remote-device-commander"
install -m755 "$repo/services/client/packaging/alpine/remote-device-commander.initd" "$recipe/remote-device-commander.initd"
sed -e "s/@VERSION@/$pkgver/g" -e "s/@ARCH@/$arch/g" \
    "$repo/services/client/packaging/alpine/APKBUILD" > "$recipe/APKBUILD"
for hook in post-install post-upgrade; do
    {
        printf '#!/bin/sh\nset -- configure\n'
        if [ "$hook" = post-upgrade ]; then printf 'set -- configure upgrade\n'; fi
        cat "$repo/services/client/packaging/linux/postinst"
    } > "$recipe/remote-device-commander.$hook"
done
cat "$repo/services/client/packaging/alpine/pre-deinstall" "$repo/services/client/packaging/linux/unregister" > "$recipe/remote-device-commander.pre-deinstall"
chmod 755 "$recipe"/remote-device-commander.post-* "$recipe/remote-device-commander.pre-deinstall"
# The private key remains in the builder. Only the matching public key is output.
export PACKAGER_PRIVKEY="$signing_key"
export PACKAGER="Remote Device Commander"
(
    cd "$recipe"
    abuild -F -P "$stage/packages" -s "$stage/distfiles" checksum
    if [ "$install_dependencies" = yes ]; then
        abuild -F -P "$stage/packages" -s "$stage/distfiles" -r
    else
        # All dependencies must already be present in the offline signing image.
        abuild -F -P "$stage/packages" -s "$stage/distfiles"
    fi
)
package=$(find "$stage/packages" -type f -name "remote-device-commander-$pkgver-r0.apk")
[ -f "$package" ]
# APK v2 has concatenated gzip streams; GNU tar can inspect the data member.
# The independent install test verifies signatures and the installed byte payload.
install -m644 "$package" "$output/$name.apk"
install -m644 "$signing_key.pub" "$output/$(basename "$signing_key").pub"
printf 'apk_version=%s-r0\napk_arch=%s\n' "$pkgver" "$arch" > "$output/$name.apk-info"
