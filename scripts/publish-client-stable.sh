#!/usr/bin/env bash
# Explicit stable publication. Never change a published tag or a Nightly asset.
set -euo pipefail

[[ $# == 2 ]] || { echo "usage: $0 VERIFIED_ASSETS VERSION" >&2; exit 2; }
source_dir=$(realpath -- "$1")
version=$2
[[ "${GITHUB_REF:-}" == refs/heads/main && "${GITHUB_EVENT_NAME:-}" == workflow_dispatch ]]
[[ "$GITHUB_SHA" =~ ^[0-9a-f]{40}$ ]]
[[ "$version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]
tag="v$version"
prefix="stable-$version-${GITHUB_SHA:0:12}"
catalog="$source_dir/$prefix-catalog.json"
jq -e --arg sha "$GITHUB_SHA" --arg version "$version+${GITHUB_SHA:0:12}" '
    .channel == "stable" and .commit == $sha and .version == $version and
    .alpine_packages == "signed" and (.targets | length == 5) and
    ([.targets[].files[]] | length == 15)
' "$catalog" >/dev/null
(cd "$source_dir" && sha256sum -c "$prefix-SHA256SUMS")
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT

# Check both release and ref; never overwrite existing stable state.
if gh release view "$tag" > "$tmp/release" 2>&1; then
    echo "Stable release already exists: $tag" >&2
    exit 1
fi
for endpoint in "releases/tags/$tag" "git/ref/tags/$tag"; do
    if gh api -i "repos/$GITHUB_REPOSITORY/$endpoint" > "$tmp/http" 2>&1 ||
        ! grep -Eq '^HTTP/[^ ]+ 404([[:space:]]|$)' "$tmp/http"; then
        echo "Cannot establish absence of $endpoint" >&2
        exit 1
    fi
done
for path in "$source_dir"/*; do
    [[ -f "$path" && ! -L "$path" && "${path##*/}" == "$prefix-"* ]]
done
cat > "$tmp/notes" <<EOF
**RDC Stable $version**

Commit: $GITHUB_SHA

Verified five-target native build and package matrix. Alpine packages use the configured release key; ARMv7 execution is emulated in CI. SHA-256 integrity does not claim an independent whole-manifest signature or Authenticode. Installers and device enrollment are separate. Nightly remains a separate development channel.
EOF
printf '%s\n' "$prefix" > "$tmp/latest.txt"
gh release create "$tag" "$source_dir"/* "$tmp/latest.txt" --target "$GITHUB_SHA" --draft --latest=false \
    --title "RDC Stable $version" --notes-file "$tmp/notes"
gh release view "$tag" --json isDraft,isPrerelease,tagName,assets,targetCommitish > "$tmp/uploaded"
jq -e --arg tag "$tag" --arg sha "$GITHUB_SHA" '
    .isDraft and (.isPrerelease | not) and .tagName == $tag and .targetCommitish == $sha
' "$tmp/uploaded" >/dev/null
for path in "$source_dir"/* "$tmp/latest.txt"; do
    filename="${path##*/}"
    size=$(wc -c < "$path" | tr -d ' ')
    jq -e --arg name "$filename" --argjson size "$size" '
        any(.assets[]; .name == $name and .size == $size)
    ' "$tmp/uploaded" >/dev/null
done
gh release edit "$tag" --draft=false --latest=true
gh api "repos/$GITHUB_REPOSITORY/git/ref/tags/$tag" --jq .object.sha > "$tmp/ref"
[[ "$(cat "$tmp/ref")" == "$GITHUB_SHA" ]]
echo "Published https://github.com/$GITHUB_REPOSITORY/releases/tag/$tag"
