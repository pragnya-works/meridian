#!/bin/bash
set -euo pipefail

dmg=${1:?Usage: bash tests/macos-dmg.sh path/to/Meridian.dmg [architecture ...]}
shift
if (( $# == 0 )); then set -- "$(uname -m)"; fi
root=$(cd "$(dirname "$0")/.." && pwd)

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

"$root/target/macos-tools/bin/python" - "$volume" <<'PY'
import sys
from pathlib import Path

from ds_store import DSStore
from mac_alias import Alias

volume = Path(sys.argv[1])
with DSStore.open(str(volume / ".DS_Store"), "rb") as store:
    assert store["."]["icvl"] == (b"type", b"icnv"), "Finder should use icon view"
    window = store["."]["bwsp"]
    assert not window["ShowToolbar"] and not window["ShowSidebar"], window
    assert window["WindowBounds"].endswith(", {560, 312}}"), window
    view = store["."]["icvp"]
    assert view["backgroundType"] == 2 and view["iconSize"] == 96, view
    filename = Alias.from_bytes(view["backgroundImageAlias"]).target.filename
    assert filename == ".background.tiff" and (volume / filename).stat().st_size > 0
    assert store["Meridian.app"]["Iloc"] == (158, 171), "Meridian should be on the left"
    assert store["Applications"]["Iloc"] == (402, 171), "Applications should be on the right"
print("DMG contains the branded Finder window and both drag-and-drop positions.")
PY
artwork=$(tiffutil -info "$volume/.background.tiff")
grep -Fq 'Image Width: 560 Image Length: 280' <<< "$artwork"
grep -Fq 'Image Width: 1120 Image Length: 560' <<< "$artwork"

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
resources="$app/Contents/Resources"
assets="$root/crates/meridian-ui/assets"
[[ -s "$resources/$(plutil -extract CFBundleIconFile raw "$plist")" ]]
cmp "$root/LICENSE" "$resources/LICENSE"
cmp "$assets/phosphor/LICENSE" "$resources/Phosphor-LICENSE.txt"
cmp "$assets/fonts/OFL.txt" "$resources/Geist-OFL.txt"
cmp "$assets/fonts/NotoSansBengali-OFL.txt" "$resources/NotoSansBengali-OFL.txt"
echo "Installed app contains the project, icon, and font licenses."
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
