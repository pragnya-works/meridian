#!/bin/bash
set -euo pipefail

if (( $# != 3 )); then
    echo "Usage: $0 <dmg> <tag> <build>" >&2
    exit 2
fi
dmg_file=$1 tag=$2 build=$3
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+-preview\.[1-9][0-9]*$ ]] || { echo "Invalid tag $tag." >&2; exit 1; }
[[ "$build" =~ ^[1-9][0-9]{0,6}$ && "$tag" == *".$build" ]] || { echo "Build $build does not match $tag." >&2; exit 1; }
[[ -s "$dmg_file" ]] || { echo "Missing $dmg_file." >&2; exit 1; }
: "${CLOUDFLARE_ACCOUNT_ID:?Pass the Cloudflare account id as CLOUDFLARE_ACCOUNT_ID}"
: "${CLOUDFLARE_API_TOKEN:?Pass the R2 API token as CLOUDFLARE_API_TOKEN}"
: "${MERIDIAN_UPDATE_SIGNING_KEY:?Pass the ed25519 update signing key as MERIDIAN_UPDATE_SIGNING_KEY}"

bucket=meridian-downloads
dmg=Meridian-macOS-universal.dmg
wrangler=(npx --yes wrangler@4.171.0)
site=${MERIDIAN_SITE_URL:-https://getmeridian-app.com}
endpoint="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID/r2/buckets/$bucket/objects"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
api_status=0
current=0
current_tag=

url_key() {
    jq -rn --arg key "$1" '$key | split("/") | map(@uri) | join("/")'
}

r2_api() {
    local method=$1 path=$2 output=$3
    shift 3
    local status
    if ! status=$(curl --silent --show-error --retry 3 --connect-timeout 10 --max-time 60 \
        --request "$method" \
        --header "Authorization: Bearer $CLOUDFLARE_API_TOKEN" \
        --header "Accept: application/json" \
        --output "$output" \
        --write-out '%{http_code}' \
        "$@" "$endpoint$path"); then
        echo "The Cloudflare R2 API could not be reached." >&2
        return 1
    fi
    api_status=$status
}

read_latest() {
    local encoded
    encoded=$(url_key macos/latest.json)
    if ! r2_api GET "/$encoded" "$scratch/latest.json"; then
        exit 1
    fi
    if [[ "$api_status" == 404 ]]; then
        current=0
        current_tag=
        return 0
    fi
    if [[ "$api_status" != 200 ]]; then
        echo "Reading the R2 latest pointer failed with HTTP $api_status." >&2
        exit 1
    fi
    if ! jq -e '
        . as $latest
        | (($latest.build | type) == "number")
          and ($latest.build == ($latest.build | floor))
          and ($latest.build >= 1)
          and ($latest.build <= 9999999)
          and (($latest.tag | type) == "string")
          and ($latest.tag | test("^v[0-9]+\\.[0-9]+\\.[0-9]+-preview\\.[1-9][0-9]*$"))
          and ($latest.tag | endswith("." + ($latest.build | tostring)))
    ' "$scratch/latest.json" >/dev/null; then
        echo "The R2 latest pointer is invalid; fix macos/latest.json before publishing." >&2
        exit 1
    fi
    current=$(jq -r .build "$scratch/latest.json")
    current_tag=$(jq -r .tag "$scratch/latest.json")
}

print_api_error() {
    local action=$1 response=$2 message
    message=$(jq -r '.errors[0].message // empty' "$response" 2>/dev/null || true)
    if [[ -n "$message" ]]; then
        echo "Cloudflare R2 $action failed: $message" >&2
    else
        echo "Cloudflare R2 $action failed with HTTP $api_status." >&2
    fi
}

list_obsolete_keys() {
    local keep_tag=$1 output=$2 page="$scratch/page.json" cursor=
    local args
    : > "$output"
    while :; do
        args=(--get --data-urlencode 'prefix=macos/' --data-urlencode 'per_page=1000')
        if [[ -n "$cursor" ]]; then
            args+=(--data-urlencode "cursor=$cursor")
        fi
        if ! r2_api GET '' "$page" "${args[@]}"; then
            return 1
        fi
        if [[ "$api_status" != 200 ]] || ! jq -e '.success == true' "$page" >/dev/null 2>&1; then
            print_api_error 'list objects' "$page"
            return 1
        fi
        if ! jq -r --arg keep "macos/$keep_tag/" '
            if (.result | type) != "array" or any(.result[]; (.key | type) != "string") then
                error("invalid object list")
            else
                .result[].key
                | select(test("^macos/v[0-9]+\\.[0-9]+\\.[0-9]+-preview\\.[1-9][0-9]*/"))
                | select(startswith($keep) | not)
            end
        ' "$page" >> "$output"; then
            echo "Cloudflare R2 returned an invalid object list." >&2
            return 1
        fi
        if [[ $(jq -r 'if .result_info.is_truncated == true then "yes" else "no" end' "$page") == no ]]; then
            break
        fi
        cursor=$(jq -r '.result_info.cursor // empty' "$page")
        if [[ -z "$cursor" ]]; then
            echo "Cloudflare R2 returned a truncated object list without a cursor." >&2
            return 1
        fi
    done
}

delete_key() {
    local key=$1 encoded response="$scratch/delete.json"
    encoded=$(url_key "$key")
    if ! r2_api DELETE "/$encoded" "$response"; then
        return 1
    fi
    if [[ "$api_status" == 404 ]]; then
        return 0
    fi
    if [[ "$api_status" == 2[0-9][0-9] ]]; then
        if [[ -s "$response" ]] && ! jq -e '.success == true' "$response" >/dev/null 2>&1; then
            print_api_error "delete $key" "$response"
            return 1
        fi
        return 0
    fi
    print_api_error "delete $key" "$response"
    return 1
}

sweep_obsolete_objects() {
    local keep_tag=$1 obsolete="$scratch/obsolete.txt" key failures=0 deleted=0
    if ! list_obsolete_keys "$keep_tag" "$obsolete"; then
        return 1
    fi
    while IFS= read -r key; do
        [[ -n "$key" ]] || continue
        if delete_key "$key"; then
            deleted=$((deleted + 1))
        else
            echo "Failed to delete obsolete R2 object $key." >&2
            failures=$((failures + 1))
        fi
    done < "$obsolete"
    if (( failures > 0 )); then
        echo "R2 cleanup failed for $failures object(s)." >&2
        return 1
    fi
    if (( deleted > 0 )); then
        echo "Deleted $deleted obsolete macOS object(s) from R2."
    fi
}

site_request() {
    local url=$1
    shift
    if ! site_status=$(curl --silent --show-error --retry 3 --retry-max-time 30 --connect-timeout 10 --max-time 60 \
        --write-out '%{http_code}' "$@" "$url"); then
        echo "The public site could not be read at $url." >&2
        return 1
    fi
}

verify_site() {
    local expected_tag=$1 expected_build=$2 expected_bytes=$3 length served
    local pointer="$site/download/macos/latest.json" download="$site/download/macos/$expected_tag/$dmg"
    site_request "$pointer" --output "$scratch/site.json" || return 1
    if [[ "$site_status" != 200 ]]; then
        echo "$pointer answered HTTP $site_status, not 200." >&2
        return 1
    fi
    if ! jq -es 'length == 1 and (.[0] | (.tag | type) == "string" and (.build | type) == "number")' \
        "$scratch/site.json" >/dev/null 2>&1; then
        echo "$pointer did not serve a valid latest.json." >&2
        return 1
    fi
    if ! jq -e --arg tag "$expected_tag" --argjson build "$expected_build" \
        '.tag == $tag and .build == $build' "$scratch/site.json" >/dev/null; then
        served=$(jq -c '{tag, build}' "$scratch/site.json")
        echo "$pointer serves $served, not $expected_tag build $expected_build." >&2
        return 1
    fi
    site_request "$download" --head --output "$scratch/site-headers" || return 1
    if [[ "$site_status" != 200 ]]; then
        echo "HEAD $download answered HTTP $site_status, not 200." >&2
        return 1
    fi
    [[ -n "$expected_bytes" ]] || return 0
    length=$(awk '{sub(/\r$/, "")} tolower($1) == "content-length:" {found = $2} END {print found}' \
        "$scratch/site-headers")
    if [[ "$length" != "$expected_bytes" ]]; then
        echo "HEAD $download answered Content-Length ${length:-none}, not $expected_bytes." >&2
        return 1
    fi
}

read_latest

repo_root=$(cd "$(dirname "$0")/.." && pwd)
signer=${MERIDIAN_UPDATE_SIGNER:-}
if [[ -z "$signer" ]]; then
    signer=$repo_root/target/release/update-sign
    if [[ ! -x "$signer" ]]; then
        (cd "$repo_root" && cargo build --release --locked -p meridian-update --bin update-sign)
    fi
fi
[[ -x "$signer" ]] || { echo "The update signer is not executable: $signer" >&2; exit 1; }
signature=$("$signer" "$dmg_file") || { echo "Signing the DMG failed." >&2; exit 1; }
[[ "$signature" =~ ^[A-Za-z0-9+/]{86}==$ ]] || { echo "The update signer produced an invalid signature." >&2; exit 1; }
bytes=$(($(wc -c < "$dmg_file")))

digest=$(shasum -a 256 "$dmg_file" | cut -d ' ' -f 1)
"${wrangler[@]}" r2 object put "$bucket/macos/$tag/$dmg" --remote --file "$dmg_file" \
    --content-type application/x-apple-diskimage
"${wrangler[@]}" r2 object get "$bucket/macos/$tag/$dmg" --remote --file "$scratch/uploaded.dmg"
[[ "$(shasum -a 256 "$scratch/uploaded.dmg" | cut -d ' ' -f 1)" == "$digest" ]] ||
    { echo "The DMG in R2 does not match the verified build." >&2; exit 1; }

read_latest
published_tag=$current_tag
published_build=$current
if (( build <= current )); then
    echo "R2 already serves build $current; leaving the latest pointer alone."
else
    jq -n --arg tag "$tag" --argjson build "$build" --arg sha256 "$digest"         --argjson bytes "$bytes" --arg signature "$signature"         '{tag: $tag, build: $build, sha256: $sha256, bytes: $bytes, signature: $signature}' > "$scratch/next.json"
    "${wrangler[@]}" r2 object put "$bucket/macos/latest.json" --remote --file "$scratch/next.json" \
        --content-type application/json --cache-control no-store
    published_tag=$tag
    published_build=$build
    echo "The R2 latest pointer now names $tag."
fi

published_bytes=
if [[ "$published_tag" == "$tag" ]]; then
    published_bytes=$bytes
fi
if ! verify_site "$published_tag" "$published_build" "$published_bytes"; then
    echo "R2 should serve $published_tag, but $site does not. Check the site's Worker deployment and routes, not R2." >&2
    echo "No old R2 objects were deleted. Fix the site, then re-run this publisher; that is safe." >&2
    exit 1
fi
echo "$site serves $published_tag."

if ! sweep_obsolete_objects "$published_tag"; then
    echo "R2 cleanup failed. Re-running this publisher is safe and will retry cleanup." >&2
    exit 1
fi
