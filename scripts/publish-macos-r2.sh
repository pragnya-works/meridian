#!/bin/bash
# Uploads a verified DMG to the R2 bucket the landing page serves downloads from,
# then moves the latest pointer forward. Re-running a build is safe and never moves it back.
set -euo pipefail

if (( $# != 3 )); then
    echo "Usage: $0 <dmg> <tag> <build>" >&2
    exit 2
fi
dmg_file=$1 tag=$2 build=$3
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+-preview\.[1-9][0-9]*$ ]] || { echo "Invalid tag $tag." >&2; exit 1; }
[[ "$build" =~ ^[1-9][0-9]{0,6}$ && "$tag" == *".$build" ]] || { echo "Build $build does not match $tag." >&2; exit 1; }
[[ -s "$dmg_file" ]] || { echo "Missing $dmg_file." >&2; exit 1; }

bucket=meridian-downloads
dmg=Meridian-macOS-universal.dmg
wrangler=(npx --yes wrangler@4.171.0)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

digest=$(shasum -a 256 "$dmg_file" | cut -d ' ' -f 1)
"${wrangler[@]}" r2 object put "$bucket/macos/$tag/$dmg" --remote --file "$dmg_file" \
    --content-type application/x-apple-diskimage
"${wrangler[@]}" r2 object get "$bucket/macos/$tag/$dmg" --remote --file "$scratch/uploaded.dmg"
[[ "$(shasum -a 256 "$scratch/uploaded.dmg" | cut -d ' ' -f 1)" == "$digest" ]] ||
    { echo "The DMG in R2 does not match the verified build." >&2; exit 1; }

if "${wrangler[@]}" r2 object get "$bucket/macos/latest.json" --remote --file "$scratch/latest.json" 2> "$scratch/latest.err"; then
    current=$(jq -er '.build | numbers' "$scratch/latest.json")
elif grep -q 'does not exist' "$scratch/latest.err"; then
    current=0
else
    cat "$scratch/latest.err" >&2
    exit 1
fi
if (( build <= current )); then
    echo "R2 already serves build $current; leaving the latest pointer alone."
    exit 0
fi
jq -n --arg tag "$tag" --argjson build "$build" '{tag: $tag, build: $build}' > "$scratch/next.json"
"${wrangler[@]}" r2 object put "$bucket/macos/latest.json" --remote --file "$scratch/next.json" \
    --content-type application/json --cache-control no-store
echo "Landing page downloads now serve $tag."
