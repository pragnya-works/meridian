#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
build=${1:-0}
if [[ ! "$build" =~ ^(0|[1-9][0-9]{0,6})$ ]] || (( $# > 1 )); then
    echo "Usage: bash scripts/package-macos.sh [build-number]" >&2
    exit 1
fi
# Apple limits the second and third CFBundleVersion components to two digits each.
bundle_version="$((1 + build / 10000)).$((build / 100 % 100)).$((build % 100))"
package_id=$(cargo pkgid --locked -p meridian-cli)
version=${package_id##*[@#]}
version=${version%%[-+]*}
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]

out="$PWD/target/macos"
mkdir -p "$out"
tmp=$(mktemp -d "$out/.package.XXXXXX")
trap 'rm -r "$tmp"' EXIT

staging="$tmp/image"
contents="$staging/Meridian.app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
ln -s /Applications "$staging/Applications"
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
        sips -z "$pixels" "$pixels" crates/meridian-ui/assets/app-icon.png \
            --out "$iconset/icon_${size}x${size}${suffix}.png" > /dev/null
    done
done
iconutil -c icns "$iconset" -o "$contents/Resources/Meridian.icns"
cp LICENSE "$contents/Resources/LICENSE"
cp crates/meridian-ui/assets/lucide/LICENSE "$contents/Resources/Lucide-LICENSE.txt"
cp crates/meridian-ui/assets/fonts/OFL.txt "$contents/Resources/Geist-OFL.txt"
cp crates/meridian-ui/assets/fonts/NotoSansBengali-OFL.txt "$contents/Resources/"

sign=(--sign -)
if [[ -n "${MACOS_SIGNING_IDENTITY:-}" ]]; then
    sign=(--sign "$MACOS_SIGNING_IDENTITY" --timestamp)
    if [[ -n "${MACOS_SIGNING_KEYCHAIN:-}" ]]; then
        sign+=(--keychain "$MACOS_SIGNING_KEYCHAIN")
    fi
fi
codesign --force --options runtime "${sign[@]}" "$staging/Meridian.app"

dmg=Meridian-macOS-universal.dmg
hdiutil create -srcfolder "$staging" -volname Meridian -fs HFS+ \
    -format UDZO "$tmp/$dmg"
if [[ -n "${MACOS_SIGNING_IDENTITY:-}" ]]; then
    codesign "${sign[@]}" "$tmp/$dmg"
fi
mv -f "$tmp/$dmg" "$out/$dmg"
printf 'Created %s\n' "$out/$dmg"
