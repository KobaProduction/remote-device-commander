#!/usr/bin/env bash
# Promote the exact successful Nightly commit, retaining its numeric package version.
set -euo pipefail
[[ "${GITHUB_REF:-}" == refs/heads/stable && "${GITHUB_EVENT_NAME:-}" == push ]]
[[ "${GITHUB_SHA:-}" =~ ^[0-9a-f]{40}$ ]]
[[ -n "${GITHUB_OUTPUT:-}" ]]
# A release must never originate from an unprotected promotion branch.
[[ "$(gh api "repos/$GITHUB_REPOSITORY/branches/stable" --jq .protected)" == true ]]

tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
# A rolling Nightly is the release candidate. Refuse an older merge or an
# unrelated commit; never assign an untested build a Stable version.
gh release download nightly --pattern latest.txt --dir "$tmp"
mapfile -t pointer < "$tmp/latest.txt"
[[ ${#pointer[@]} == 2 ]]
[[ "${pointer[0]}" =~ ^nightly-([0-9]+\.[0-9]+\.[0-9]+)-([0-9a-f]{12})$ ]]
version=${BASH_REMATCH[1]}
candidate_short=${BASH_REMATCH[2]}
candidate=$(gh api "repos/$GITHUB_REPOSITORY/git/ref/tags/nightly" --jq .object.sha)
[[ "$candidate" =~ ^[0-9a-f]{40}$ && "$candidate_short" == "${candidate:0:12}" ]]
# A protected PR merge may create a different commit while retaining the
# exact tested tree. No release is allowed if the contents differ.
git fetch --no-tags --depth=1 origin "$candidate"
[[ "$(git rev-parse "$candidate^{tree}")" == "$(git rev-parse "$GITHUB_SHA^{tree}")" ]]
[[ "${pointer[1]}" =~ ^[1-9][0-9]*$ ]]

# GitHub's successful Nightly run is independent evidence of the candidate.
gh api --paginate "repos/$GITHUB_REPOSITORY/actions/workflows/client-artifacts.yml/runs?head_sha=$candidate&event=push&status=success&per_page=100" \
    --jq '.workflow_runs[] | select(.head_branch == "main" and .conclusion == "success") | .id' > "$tmp/runs"
[[ -s "$tmp/runs" ]]

# Versions only move forward; existing Stable tags are immutable.
gh release list --limit 100 --json tagName,isPrerelease --jq '.[] | select(.isPrerelease == false and (.tagName | test("^v[0-9]+\\.[0-9]+\\.[0-9]+$"))) | .tagName' > "$tmp/tags"
node - "$version" "$tmp/tags" <<'NODE'
const fs = require('node:fs');
const current = process.argv[2].split('.').map(BigInt);
const tags = fs.readFileSync(process.argv[3], 'utf8').trim().split('\n').filter(Boolean);
for (const tag of tags) {
  const previous = tag.slice(1).split('.').map(BigInt);
  const newer = current.findIndex((value, i) => value !== previous[i]);
  if (newer === -1 || current[newer] < previous[newer]) {
    throw new Error(`Stable ${tag} is not older than candidate ${process.argv[2]}`);
  }
}
NODE
node scripts/client-release.mjs version "${pointer[1]}" "$GITHUB_SHA" "$version" > /dev/null
printf 'version=%s\n' "$version" >> "$GITHUB_OUTPUT"
printf 'Promoting Nightly %s (%s) as Stable commit %s\n' "$version" "$candidate" "$GITHUB_SHA"
