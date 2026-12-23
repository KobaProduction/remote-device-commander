#!/usr/bin/env bash
# Publish only the rolling nightly prerelease. Stable tags/releases are untouched.
set -euo pipefail

[[ $# == 2 ]] || { echo "usage: $0 VERIFIED_ASSETS RUN_NUMBER" >&2; exit 2; }
source_dir=$(realpath -- "$1")
run_number=$2
[[ "$run_number" =~ ^[1-9][0-9]*$ ]]
[[ "${GITHUB_REF:-}" == refs/heads/main && "${GITHUB_EVENT_NAME:-}" == push ]]
[[ "$GITHUB_SHA" =~ ^[0-9a-f]{40}$ ]]
shopt -s nullglob
catalogs=("$source_dir"/nightly-*-catalog.json)
[[ ${#catalogs[@]} == 1 ]]
version=$(jq -er --arg sha "$GITHUB_SHA" '
    select(.channel == "nightly" and .commit == $sha)
    | .version | select(test("^[0-9]+\\.[0-9]+\\.[0-9]+\\+[0-9a-f]{12}$"))
' "${catalogs[0]}")
prefix="nightly-${version/+/-}"
[[ "$prefix" == *"-${GITHUB_SHA:0:12}" ]]
[[ "${catalogs[0]}" == "$source_dir/$prefix-catalog.json" ]]
(cd "$source_dir" && sha256sum -c "$prefix-SHA256SUMS")
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT

# Use a single rolling prerelease. Upload version-qualified assets first;
# a downloader holding the old pointer can still retrieve its exact bytes.
if ! gh release view nightly --json tagName,isPrerelease,isDraft,assets > "$tmp/release.json" 2>"$tmp/error"; then
    # Distinguish an absent release from unavailable credentials or API failure.
    if gh api -i "repos/$GITHUB_REPOSITORY/releases/tags/nightly" > "$tmp/http" 2>&1 ||
        ! grep -Eq '^HTTP/[^ ]+ 404([[:space:]]|$)' "$tmp/http"; then
        cat "$tmp/error" >&2
        exit 1
    fi
    gh release create nightly --target "$GITHUB_SHA" --draft --prerelease --latest=false \
        --title "RDC Nightly" --notes "Preparing first verified nightly."
    gh release view nightly --json tagName,isPrerelease,isDraft,assets > "$tmp/release.json"
fi
jq -e '.tagName == "nightly" and .isPrerelease == true' "$tmp/release.json" >/dev/null

previous=""
if jq -e 'any(.assets[]; .name == "latest.txt")' "$tmp/release.json" >/dev/null; then
    gh release download nightly --pattern latest.txt --dir "$tmp"
    previous=$(sed -n '1p' "$tmp/latest.txt")
    old_run=$(sed -n '2p' "$tmp/latest.txt")
    [[ "$previous" =~ ^nightly-[0-9]+\.[0-9]+\.[0-9]+-[0-9a-f]{12}$ ]]
    [[ "$old_run" =~ ^[1-9][0-9]*$ ]]
    if (( old_run > run_number )); then
        echo "A newer successful nightly is already published; refusing regression."
        exit 0
    fi
    if (( old_run == run_number )); then
        [[ "$previous" == "$prefix" ]] || { echo "Run identity conflict" >&2; exit 1; }
    fi
fi

# On retry, accept an existing asset only if its actual bytes match.
for path in "$source_dir"/*; do
    [[ -f "$path" && ! -L "$path" ]]
    filename="${path##*/}"
    [[ "$filename" == "$prefix-"* ]]
    if jq -e --arg name "$filename" 'any(.assets[]; .name == $name)' "$tmp/release.json" >/dev/null; then
        mkdir -p "$tmp/previous"
        gh release download nightly --pattern "$filename" --dir "$tmp/previous"
        cmp "$path" "$tmp/previous/$filename"
    else
        gh release upload nightly "$path"
    fi
done

# Verify the full uploaded inventory before changing the public pointer.
gh release view nightly --json assets > "$tmp/uploaded.json"
for path in "$source_dir"/*; do
    filename="${path##*/}"
    size=$(wc -c < "$path" | tr -d ' ')
    jq -e --arg name "$filename" --argjson size "$size" \
        'any(.assets[]; .name == $name and .size == $size)' "$tmp/uploaded.json" >/dev/null
done
# Check existence before PATCH: GitHub can return 422 for a missing ref.
if gh api -i "repos/$GITHUB_REPOSITORY/git/ref/tags/nightly" > "$tmp/tag-response" 2>&1; then
    gh api --method PATCH "repos/$GITHUB_REPOSITORY/git/refs/tags/nightly" \
        -f sha="$GITHUB_SHA" -F force=true >/dev/null
elif grep -Eq '^HTTP/[^ ]+ 404([[:space:]]|$)' "$tmp/tag-response"; then
    gh api --method POST "repos/$GITHUB_REPOSITORY/git/refs" \
        -f ref=refs/tags/nightly -f sha="$GITHUB_SHA" >/dev/null
else
    cat "$tmp/tag-response" >&2
    exit 1
fi
printf '%s\n%s\n' "$prefix" "$run_number" > "$tmp/latest.txt"
gh release upload nightly "$tmp/latest.txt" --clobber
alpine=$(jq -er '.alpine_packages // "withheld"' "${catalogs[0]}")
case "$alpine" in
    signed) alpine_note="APKs are signed with the configured Alpine release key." ;;
    withheld) alpine_note="APKs withheld: protected signing did not pass. Portable Linux binaries remain available." ;;
    *) exit 1 ;;
esac
cat > "$tmp/notes" <<EOF
**Nightly prerelease $version** — tested development builds, not a stable release.

Commit: $GITHUB_SHA

[Nightly downloads](https://remote-device-commander.koba.nexus/downloads/nightly)

[Current download manifest](https://github.com/$GITHUB_REPOSITORY/releases/download/nightly/$prefix-catalog.json) · [SHA-256 checksums](https://github.com/$GITHUB_REPOSITORY/releases/download/nightly/$prefix-SHA256SUMS)

Linux (x86-64, ARM64, ARMv7 hard-float):
\`\`\`sh
curl -fL --progress-bar --connect-timeout 15 --max-time 60 https://remote-device-commander.koba.nexus/scripts/connect.sh | sh -s -- --nightly
\`\`\`

Current asset prefix: \`$prefix-\`. The catalog, SHA256SUMS, build evidence, portable binaries and DEB/RPM/APK/MSI packages use this prefix. $alpine_note No Authenticode or whole-manifest signature is claimed. ARMv7 execution is emulated in CI. Installation and account pairing are separate.

Stable releases are promoted automatically from matching tested trees on the protected stable branch.
EOF
gh release edit nightly --draft=false --prerelease --latest=false --title "RDC Nightly $version" --notes-file "$tmp/notes"

# Retain the current and immediately previous build for in-flight downloads.
# Only remove version-qualified assets created by this workflow.
if [[ "$previous" != "$prefix" ]]; then
    jq -r '.assets[].name' "$tmp/uploaded.json" | while IFS= read -r name; do
        if [[ "$name" =~ ^nightly-[0-9]+\.[0-9]+\.[0-9]+-[0-9a-f]{12}- ]] &&
            [[ "$name" != "$prefix-"* ]] &&
            { [[ -z "$previous" ]] || [[ "$name" != "$previous-"* ]]; }; then
            gh release delete-asset nightly "$name" --yes
        fi
    done
fi
echo "Published https://github.com/$GITHUB_REPOSITORY/releases/tag/nightly"
