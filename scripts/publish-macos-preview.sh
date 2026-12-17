#!/bin/bash
set -euo pipefail

if [[ "${GITHUB_EVENT_NAME:-}" != push || "${GITHUB_REF:-}" != refs/heads/main ]]; then
    echo "Only a main push publishes a preview."
    exit 0
fi

cd "$(dirname "$0")/.."
sha=$(git rev-parse HEAD)
if [[ "$sha" != "${GITHUB_SHA:?Missing the GitHub Actions commit}" ]]; then
    echo "The checkout does not match the GitHub Actions commit." >&2
    exit 1
fi
build=$(git rev-list --count "$sha")
[[ "$build" =~ ^[1-9][0-9]{0,6}$ ]]
version=$(awk -F '"' '/^version = / {print $2; exit}' crates/meridian-cli/Cargo.toml)
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
tag="v$version-preview.$build"

# Check every credential before the first side effect so a misconfigured
# workflow fails before anything is published.
# The repository comes from Actions, never a fixed name: after a transfer or
# rename the old name only redirects, and release writes through it fail.
: "${GITHUB_REPOSITORY:?Missing the GitHub Actions repository}"
[[ "$GITHUB_REPOSITORY" =~ ^[A-Za-z0-9-]+/[A-Za-z0-9._-]+$ ]] ||
    { echo "GITHUB_REPOSITORY is not owner/name." >&2; exit 1; }
: "${GH_TOKEN:?Pass the workflow GitHub token as GH_TOKEN}"
: "${CLOUDFLARE_ACCOUNT_ID:?Pass the Cloudflare account id as CLOUDFLARE_ACCOUNT_ID}"
: "${CLOUDFLARE_API_TOKEN:?Pass the R2 API token as CLOUDFLARE_API_TOKEN}"
: "${MERIDIAN_UPDATE_SIGNING_KEY:?Pass the ed25519 update signing key as MERIDIAN_UPDATE_SIGNING_KEY}"

dmg=Meridian-macOS-universal.dmg
cd artifacts/macos
shasum -a 256 -c "$dmg.sha256"
digest="sha256:$(shasum -a 256 "$dmg" | cut -d ' ' -f 1)"
checksum_digest="sha256:$(shasum -a 256 "$dmg.sha256" | cut -d ' ' -f 1)"

export GH_REPO="$GITHUB_REPOSITORY"
export GH_PROMPT_DISABLED=1
repo="repos/$GH_REPO"

if tagged_sha=$(gh api "$repo/commits/$tag" --jq .sha 2>/dev/null); then
    [[ "$tagged_sha" == "$sha" ]] || { echo "$tag points at a different commit." >&2; exit 1; }
fi
if ! gh release view "$tag" --json databaseId >/dev/null 2>&1; then
    gh release create "$tag" --draft --prerelease --target "$sha" \
        --title "Meridian $version Preview $build" --notes-file - <<EOF
Download \`$dmg\` and drag Meridian into Applications.
The same installer supports Apple Silicon and Intel Macs running macOS 13 or later.
This preview is not notarized by Apple, so macOS may block it on first open.

[Source commit](https://github.com/$GH_REPO/commit/$sha)
EOF
fi

release=$(gh release view "$tag" --json databaseId,isDraft,targetCommitish)
id=$(jq -er --arg sha "$sha" 'select(.targetCommitish == $sha) | .databaseId' <<< "$release") ||
    { echo "Release $tag targets a different commit." >&2; exit 1; }
draft=$(jq -r .isDraft <<< "$release")
if [[ "$draft" == true ]]; then
    gh release upload "$tag" "$dmg" "$dmg.sha256" --clobber
fi
gh api "$repo/releases/$id" |
    jq -e --arg dmg "$dmg" --arg digest "$digest" --arg checksum "$checksum_digest" '
        .prerelease and
        any(.assets[]; .name == $dmg and .state == "uploaded" and .digest == $digest) and
        any(.assets[]; .name == ($dmg + ".sha256") and .state == "uploaded" and .digest == $checksum)
    ' >/dev/null
if [[ "$draft" == true ]]; then
    gh release edit "$tag" --draft=false
    gh api "$repo/releases/$id" --jq 'select(.draft == false) | .html_url' | grep -q .
else
    echo "$tag is already published with the same DMG."
fi

unset GH_TOKEN
bash ../../scripts/publish-macos-r2.sh "$dmg" "$tag" "$build"
