#!/usr/bin/env bash
# Package one previously built executable; no client/installer code is compiled here.
set -euo pipefail
# Package directory modes must not inherit a private operator umask.
umask 022

if [[ $# != 4 && $# != 5 ]]; then
    echo "usage: $0 TARGET VERSION BINARY OUTPUT_DIRECTORY [portable|deb|rpm|all]" >&2
    exit 2
fi
target=$1
version=$2
binary=$(realpath -- "$3")
output=$(realpath -m -- "$4")
format=${5:-deb}
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
packaging="$repo/services/client/packaging/linux"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+~.-][0-9A-Za-z.+~-]+)?$ ]]
[[ -f "$binary" && -x "$binary" ]] || {
    echo 'Expected a regular executable input; restore artifact execute mode before packaging.' >&2
    exit 1
}

need_deb=false
need_rpm=false
case "$format" in
    portable) ;;
    deb) need_deb=true ;;
    rpm) need_rpm=true ;;
    all) need_deb=true; need_rpm=true ;;
    *) echo "unsupported package format: $format" >&2; exit 2 ;;
esac
for tool in readelf sha256sum install cmp; do command -v "$tool" >/dev/null; done
if "$need_deb"; then command -v dpkg-deb >/dev/null; command -v tar >/dev/null; fi
if "$need_rpm"; then
    for tool in rpmbuild rpm rpm2cpio cpio; do
        if ! command -v "$tool" >/dev/null; then
            echo "missing RPM packaging tool: $tool" >&2
            exit 2
        fi
    done
    # Native package versions use a distinct release field for build metadata.
    if [[ ! "$version" =~ ^([0-9]+\.[0-9]+\.[0-9]+)(\+([0-9A-Za-z.]+))?$ ]]; then
        echo 'RPM packaging expects X.Y.Z or X.Y.Z+BUILD' >&2
        exit 2
    fi
    rpm_version=${BASH_REMATCH[1]}
    rpm_release=1
    [[ -z "${BASH_REMATCH[3]:-}" ]] || rpm_release+=".${BASH_REMATCH[3]}"
fi

class=ELF64
case "$target" in
    x86_64-unknown-linux-gnu|x86_64-unknown-linux-musl)
        arch=amd64
        rpm_arch=x86_64
        machine='Advanced Micro Devices X86-64'
        loader=/lib64/ld-linux-x86-64.so.2
        ;;
    aarch64-unknown-linux-gnu|aarch64-unknown-linux-musl)
        arch=arm64
        rpm_arch=aarch64
        machine=AArch64
        loader=/lib/ld-linux-aarch64.so.1
        ;;
    armv7-unknown-linux-gnueabihf|armv7-unknown-linux-musleabihf)
        arch=armhf
        rpm_arch=armv7hl
        machine=ARM
        class=ELF32
        loader=/lib/ld-linux-armhf.so.3
        ;;
    *) echo "unsupported Linux release target: $target" >&2; exit 2 ;;
esac

export LC_ALL=C
elf_header=$(readelf -hW "$binary")
grep -Eq "Class:[[:space:]]+$class$" <<<"$elf_header"
grep -Eq "Machine:[[:space:]]+$machine$" <<<"$elf_header"
grep -Eq 'Data:.*little endian' <<<"$elf_header"
grep -Eq 'Type:[[:space:]]+(EXEC|DYN)[[:space:]]' <<<"$elf_header"
if [[ "$class" == ELF32 ]]; then
    grep -Eq 'Flags:.*hard-float ABI' <<<"$elf_header"
fi
program_headers=$(readelf -lW "$binary")
dynamic=$(readelf -dW "$binary")
if grep -Eq '\((RPATH|RUNPATH)\)' <<<"$dynamic"; then
    echo 'refusing a binary containing a builder-specific runtime search path' >&2
    exit 1
fi

deb_depends='systemd'
rpm_depends='coreutils, systemd'
glibc=''
case "$target" in
    *-musl|*-musleabihf)
        if grep -Eq '[[:space:]]INTERP[[:space:]]' <<<"$program_headers" ||
           grep -q '(NEEDED)' <<<"$dynamic"; then
            echo 'musl release must be a self-contained executable' >&2
            exit 1
        fi
        abi=static-musl
        ;;
    *)
        grep -Fq "[Requesting program interpreter: $loader]" <<<"$program_headers"
        while IFS= read -r library; do
            case "$library" in
                libc.so.6|libm.so.6|libgcc_s.so.1|ld-linux-x86-64.so.2|ld-linux-aarch64.so.1|ld-linux-armhf.so.3) ;;
                *) echo "unsupported runtime library: $library" >&2; exit 1 ;;
            esac
        done < <(sed -n 's/.*(NEEDED).*\[\(.*\)\].*/\1/p' <<<"$dynamic")
        versions=$(readelf -VW "$binary")
        glibc=$(grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' <<<"$versions" | sort -Vu | tail -1)
        [[ -n "$glibc" ]]
        abi='dynamic-gnu'
        deb_depends+=", libc6 (>= ${glibc#GLIBC_}), libgcc-s1"
        rpm_depends+=", glibc >= ${glibc#GLIBC_}, libgcc"
        ;;
esac

mkdir -p -- "$output"
stage=$(mktemp -d "$output/.rdc-package.XXXXXX")
trap 'rm -rf -- "$stage"' EXIT
name="rdc-client-$target"
install -m755 "$binary" "$stage/$name"
artifacts=("$name")

build_deb() {
    local package="$stage/deb-root"
    install -Dm755 "$stage/$name" "$package/usr/bin/rdc-client"
    install -Dm644 "$packaging/rdc-client.service" \
        "$package/usr/lib/systemd/system/rdc-client.service"
    install -Dm755 "$packaging/remote-device-commander" "$package/usr/bin/remote-device-commander"
    for script in postinst prerm postrm; do
        install -Dm755 "$packaging/$script" "$package/DEBIAN/$script"
    done
    cat "$packaging/unregister" >> "$package/DEBIAN/prerm"
    cat > "$package/DEBIAN/control" <<EOF
Package: remote-device-commander
Conflicts: rdc-client
Replaces: rdc-client
Provides: rdc-client
Version: $version
Section: admin
Priority: optional
Architecture: $arch
Maintainer: Remote Device Commander
Depends: $deb_depends
Description: Remote Device Commander native WSS client
 Account-authorized terminal and file access over outbound WSS.
 Installation does not start the client or approve a device.
EOF
    dpkg-deb --root-owner-group --build "$package" "$stage/$name.deb"
    [[ "$(dpkg-deb -f "$stage/$name.deb" Architecture)" == "$arch" ]]
    [[ "$(dpkg-deb -f "$stage/$name.deb" Version)" == "$version" ]]
    dpkg-deb --fsys-tarfile "$stage/$name.deb" |
        tar -xOf - ./usr/bin/rdc-client | cmp -s "$stage/$name" -
    artifacts+=("$name.deb")
}

# RPM scriptlets consume exactly the same external preparation/removal scripts.
# Escape literal '%' so RPM does not interpret shell/stat formats as macros.
rpm_script() {
    sed 's/%/%%/g' "$packaging/$1"
}

build_rpm() {
    local top="$stage/rpm"
    mkdir -p "$top"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}
    install -m755 "$stage/$name" "$top/SOURCES/rdc-client"
    install -m644 "$packaging/rdc-client.service" "$top/SOURCES/rdc-client.service"
    install -m755 "$packaging/remote-device-commander" "$top/SOURCES/remote-device-commander"
    cat > "$top/SPECS/rdc-client.spec" <<EOF
# Prebuilt payload must remain byte-identical to the portable executable.
%global debug_package %{nil}
%global __os_install_post %{nil}
Name: remote-device-commander
Obsoletes: rdc-client < 1:0
Provides: rdc-client = %{version}-%{release}
Version: $rpm_version
Release: $rpm_release
Summary: Remote Device Commander native WSS client
License: MIT
Source0: rdc-client
Source1: rdc-client.service
Source2: remote-device-commander
Requires: $rpm_depends

%description
Account-authorized terminal and file access over outbound WSS.
Installation does not start the client or approve a device.

%install
install -Dm755 %{SOURCE2} %{buildroot}/usr/bin/remote-device-commander
install -Dm755 %{SOURCE0} %{buildroot}/usr/bin/rdc-client
install -Dm644 %{SOURCE1} %{buildroot}/usr/lib/systemd/system/rdc-client.service

%post -p /bin/sh
set -- configure
$(rpm_script postinst)

%preun -p /bin/sh
if [ "\$1" -eq 0 ]; then
    set -- remove
$(rpm_script prerm)
$(rpm_script unregister)
fi

%postun -p /bin/sh
$(rpm_script postrm)

%files
/usr/bin/remote-device-commander
/usr/bin/rdc-client
/usr/lib/systemd/system/rdc-client.service
EOF
    rpmbuild -bb --target "$rpm_arch" --define "_topdir $top" "$top/SPECS/rdc-client.spec"
    local packages=()
    mapfile -t packages < <(find "$top/RPMS" -type f -name '*.rpm')
    [[ ${#packages[@]} == 1 ]]
    mv -- "${packages[0]}" "$stage/$name.rpm"
    [[ "$(rpm -qp --queryformat '%{ARCH}' "$stage/$name.rpm")" == "$rpm_arch" ]]
    [[ "$(rpm -qp --queryformat '%{VERSION}-%{RELEASE}' "$stage/$name.rpm")" == "$rpm_version-$rpm_release" ]]
    rpm2cpio "$stage/$name.rpm" |
        cpio --quiet -i --to-stdout './usr/bin/rdc-client' | cmp -s "$stage/$name" -
    artifacts+=("$name.rpm")
}

if "$need_deb"; then build_deb; fi
if "$need_rpm"; then build_rpm; fi
# Do not present build-only metadata as target/runtime acceptance.
printf 'version=%s\ntarget=%s\nabi=%s\nminimum_glibc=%s\n' \
    "$version" "$target" "$abi" "${glibc#GLIBC_}" > "$stage/$name.manifest"
artifacts+=("$name.manifest")
(cd "$stage" && sha256sum "${artifacts[@]}" > "$name.sha256")
artifacts+=("$name.sha256")
for artifact in "${artifacts[@]}"; do
    mv -f -- "$stage/$artifact" "$output/$artifact"
    printf '%s\n' "$output/$artifact"
done
