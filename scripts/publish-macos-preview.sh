#!/bin/bash
set -euo pipefail

if [[ "${CM_TRIGGER_SOURCE:-}" != webhook || "${CM_BRANCH:-}" != main ]]; then
    echo "Only a main push publishes a preview."
    exit 0
fi

cd "$(dirname "$0")/.."
sha=$(git rev-parse HEAD)
if [[ "$sha" != "${CM_COMMIT:?Missing Codemagic source commit}" ]]; then
    echo "The checkout does not match the Codemagic build commit." >&2
    exit 1
fi
build=${PROJECT_BUILD_NUMBER:?Missing Codemagic project build number}
[[ "$build" =~ ^[1-9][0-9]{0,6}$ ]]
version=$(awk -F '"' '/^version = / {print $2; exit}' crates/meridian-cli/Cargo.toml)
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
tag="v$version-preview.$build"

dmg=Meridian-macOS-universal.dmg
cd artifacts/macos
shasum -a 256 -c "$dmg.sha256"
digest="sha256:$(shasum -a 256 "$dmg" | cut -d ' ' -f 1)"
checksum_digest="sha256:$(shasum -a 256 "$dmg.sha256" | cut -d ' ' -f 1)"

export GH_REPO=shubho0908/meridian
export GH_PROMPT_DISABLED=1
export GH_TOKEN="${MERIDIAN_RELEASE_TOKEN:?Set the Codemagic secret MERIDIAN_RELEASE_TOKEN}"
unset MERIDIAN_RELEASE_TOKEN
repo="repos/$GH_REPO"

# Codemagic and GitHub CI run in parallel. Only release the commit GitHub checked.
runs="$repo/actions/workflows/ci.yml/runs?branch=main&event=push&head_sha=$sha&per_page=1"
for (( attempt = 1; ; attempt++ )); do
    ci=$(gh api "$runs" --jq '.workflow_runs[0] | if . == null then "pending" else .status + ":" + (.conclusion // "") end')
    case "$ci" in
        completed:success) break ;;
        completed:*) echo "GitHub CI did not pass for $sha ($ci)." >&2; exit 1 ;;
    esac
    if (( attempt >= 30 )); then
        echo "Timed out waiting for GitHub CI for $sha." >&2
        exit 1
    fi
    sleep 10
done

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
export CLOUDFLARE_API_TOKEN="${MERIDIAN_R2_TOKEN:?Set the Codemagic secret MERIDIAN_R2_TOKEN}"
unset MERIDIAN_R2_TOKEN
bash ../../scripts/publish-macos-r2.sh "$dmg" "$tag" "$build"
