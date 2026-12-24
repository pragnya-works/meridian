#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
assets=crates/meridian-ui/assets
app_icon="$assets/app-icon.png"
background_svg=scripts/macos-dmg/background.svg
licenses=(
    LICENSE:LICENSE
    "$assets/phosphor/LICENSE:Phosphor-LICENSE.txt"
    "$assets/lucide/LICENSE:Lucide-LICENSE.txt"
    "$assets/fonts/OFL.txt:Geist-OFL.txt"
    "$assets/fonts/NotoSansBengali-OFL.txt:NotoSansBengali-OFL.txt"
)

inputs=("$app_icon" "$background_svg" about.toml about.hbs scripts/macos-dmg/{layout.py,requirements.txt})
for license in "${licenses[@]}"; do
    inputs+=("${license%%:*}")
done

# CI also needs missing paths so deleting a required input still selects packaging.
if [[ $# -eq 1 && $1 == --list-inputs ]]; then
    printf '%s\0' "${inputs[@]}"
    exit 0
fi

check_inputs() {
    local input
    for input in "${inputs[@]}"; do
        if [[ ! -f "$input" || ! -r "$input" || ! -s "$input" ]]; then
            printf 'Missing, unreadable, or empty macOS packaging input: %s\n' "$input" >&2
            return 1
        fi
    done
}

if [[ $# -eq 1 && $1 == --check-inputs ]]; then
    check_inputs
    exit 0
fi
build=${1:-0}
if [[ ! "$build" =~ ^(0|[1-9][0-9]{0,6})$ ]] || (( $# > 1 )); then
    echo "Usage: bash scripts/package-macos.sh [build-number | --check-inputs]" >&2
    exit 1
fi
check_inputs
# Apple limits the second and third CFBundleVersion components to two digits each.
bundle_version="$((1 + build / 10000)).$((build / 100 % 100)).$((build % 100))"
package_id=$(cargo pkgid --locked -p meridian-cli)
version=${package_id##*[@#]}
version=${version%%[-+]*}
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]

python="$PWD/artifacts/macos-tools/bin/python"
if [[ ! -x "$python" ]]; then
    echo "Set up the DMG build tools as described in docs/macos-packaging.md." >&2
    exit 1
fi

out="$PWD/target/macos"
mkdir -p "$out"
tmp=$(mktemp -d "$out/.package.XXXXXX")
trap 'rm -r "$tmp"' EXIT

app="$tmp/Meridian.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
lipo -create \
    target/aarch64-apple-darwin/release/meridian \
    target/x86_64-apple-darwin/release/meridian \
    -output "$contents/MacOS/meridian"

cat > "$contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDisplayName</key><string>Meridian</string>
    <key>CFBundleExecutable</key><string>meridian</string>
    <key>CFBundleIconFile</key><string>Meridian.icns</string>
    <key>CFBundleIdentifier</key><string>io.github.shubho0908.meridian</string>
    <key>CFBundleName</key><string>Meridian</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$bundle_version</string>
    <key>MeridianBuildNumber</key><integer>$build</integer>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF

iconset="$tmp/Meridian.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
    for scale in 1 2; do
        suffix=
        if (( scale == 2 )); then suffix=@2x; fi
        pixels=$((size * scale))
        sips -z "$pixels" "$pixels" "$app_icon" \
            --out "$iconset/icon_${size}x${size}${suffix}.png" > /dev/null
    done
done
iconutil -c icns "$iconset" -o "$contents/Resources/Meridian.icns"
export PATH="$PWD/.release-tools/bin:$PATH"
cargo about generate --locked --workspace --fail \
    -o "$contents/Resources/THIRD_PARTY_LICENSES.html" about.hbs
for license in "${licenses[@]}"; do
    cp "${license%%:*}" "$contents/Resources/${license#*:}"
done

sign=(--sign -)
if [[ -n "${MACOS_SIGNING_IDENTITY:-}" ]]; then
    sign=(--sign "$MACOS_SIGNING_IDENTITY" --timestamp)
    if [[ -n "${MACOS_SIGNING_KEYCHAIN:-}" ]]; then
        sign+=(--keychain "$MACOS_SIGNING_KEYCHAIN")
    fi
fi
codesign --force --options runtime "${sign[@]}" "$app"

dmg=Meridian-macOS-universal.dmg
sips -s format png "$background_svg" --out "$tmp/background@2x.png" > /dev/null
sips -z 280 560 "$tmp/background@2x.png" --out "$tmp/background.png" > /dev/null
"$python" -m dmgbuild -s scripts/macos-dmg/layout.py \
    -D "app=$app" -D "background=$tmp/background.png" Meridian "$tmp/$dmg"
if [[ -n "${MACOS_SIGNING_IDENTITY:-}" ]]; then
    codesign "${sign[@]}" "$tmp/$dmg"
fi
mv -f "$tmp/$dmg" "$out/$dmg"
printf 'Created %s\n' "$out/$dmg"
