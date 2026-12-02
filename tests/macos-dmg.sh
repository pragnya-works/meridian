#!/bin/bash
set -euo pipefail

dmg=${1:?Usage: bash tests/macos-dmg.sh path/to/Meridian.dmg [architecture ...]}
shift
if (( $# == 0 )); then set -- "$(uname -m)"; fi

tmp=$(mktemp -d)
volume="$tmp/volume"
mounted=0
cleanup() {
    if (( mounted )); then hdiutil detach "$volume"; fi
    rm -r "$tmp"
}
trap cleanup EXIT

hdiutil verify "$dmg"
hdiutil attach -readonly -nobrowse -mountpoint "$volume" "$dmg"
mounted=1
[[ "$(readlink "$volume/Applications")" == /Applications ]]

home="$tmp/home"
mkdir -p "$home/Applications" "$home/.local/bin"
printf '#!/bin/sh\nexit 0\n' > "$home/.local/bin/opencode"
chmod +x "$home/.local/bin/opencode"
app="$home/Applications/Meridian.app"
ditto "$volume/Meridian.app" "$app"
hdiutil detach "$volume"
mounted=0

plist="$app/Contents/Info.plist"
plutil -lint "$plist"
[[ "$(plutil -extract CFBundlePackageType raw "$plist")" == APPL ]]
[[ "$(plutil -extract CFBundleIdentifier raw "$plist")" == io.github.shubho0908.meridian ]]
[[ "$(plutil -extract LSMinimumSystemVersion raw "$plist")" == 13.0 ]]
build=$(plutil -extract CFBundleVersion raw "$plist")
[[ "$build" =~ ^[1-9][0-9]{0,3}\.[0-9]{1,2}\.[0-9]{1,2}$ ]]
version=$(plutil -extract CFBundleShortVersionString raw "$plist")
[[ -s "$app/Contents/Resources/$(plutil -extract CFBundleIconFile raw "$plist")" ]]
binary="$app/Contents/MacOS/$(plutil -extract CFBundleExecutable raw "$plist")"
lipo "$binary" -verify_arch arm64 x86_64
codesign --verify --strict --all-architectures --verbose=2 "$app"

for cpu in "$@"; do
    # A Finder launch does not inherit an interactive shell's PATH.
    run=(env -i HOME="$home" PATH=/usr/bin:/bin:/usr/sbin:/sbin arch "-$cpu" "$binary")
    [[ "$("${run[@]}" --version)" == "meridian $version" ]]
    "${run[@]}" doctor > "$tmp/doctor.txt"
    grep -F "data dir: $home/.meridian" "$tmp/doctor.txt"
    grep -E '\[ok\] +opencode ' "$tmp/doctor.txt"
    printf 'Installed app passed the %s smoke test.\n' "$cpu"
done
