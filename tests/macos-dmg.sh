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

"$root/artifacts/macos-tools/bin/python" - "$volume" <<'PY'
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

"$root/artifacts/macos-tools/bin/python" - "$volume/.background.tiff" <<'PY'
import sys

from PIL import Image

with Image.open(sys.argv[1]) as image:
    frames = []
    for index in range(getattr(image, "n_frames", 1)):
        image.seek(index)
        frames.append(image.copy().convert("RGB"))
art = max(frames, key=lambda frame: frame.width)
assert art.size == (1120, 560), f"expected the retina DMG background, got {art.size}"

def close(actual, expected):
    return all(abs(a - b) <= 3 for a, b in zip(actual, expected))

background = (246, 244, 238)
checks = [
    ((96, 88), (24, 25, 28), "the dark half of the Seam mark"),
    ((116, 72), (91, 96, 230), "the accent half of the Seam mark"),
    ((107, 86), background, "the gap between the mark halves"),
    ((72, 52), background, "the background outside the mark"),
    ((520, 342), (111, 105, 93), "the drag-and-drop arrow"),
]
for point, expected, label in checks:
    actual = art.getpixel(point)
    assert close(actual, expected), f"{label}: expected {expected} at {point}, got {actual}"
print("DMG background renders the Seam mark and drag-and-drop arrow.")
PY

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
# The updater reads the plain-integer stamping, and it must agree with the
# digit-packed CFBundleVersion exactly.
stamped=$(plutil -extract MeridianBuildNumber raw "$plist")
[[ "$stamped" =~ ^[0-9]+$ ]]
IFS=. read -r major minor patch <<< "$build"
(( (major - 1) * 10000 + minor * 100 + patch == stamped ))
version=$(plutil -extract CFBundleShortVersionString raw "$plist")
resources="$app/Contents/Resources"
assets="$root/crates/meridian-ui/assets"
[[ -s "$resources/$(plutil -extract CFBundleIconFile raw "$plist")" ]]
cmp "$root/LICENSE" "$resources/LICENSE"
cmp "$assets/phosphor/LICENSE" "$resources/Phosphor-LICENSE.txt"
cmp "$assets/lucide/LICENSE" "$resources/Lucide-LICENSE.txt"
cmp "$assets/fonts/OFL.txt" "$resources/Geist-OFL.txt"
cmp "$assets/fonts/NotoSansBengali-OFL.txt" "$resources/NotoSansBengali-OFL.txt"
echo "Installed app contains the project, icon, and font licenses."

"$root/artifacts/macos-tools/bin/python" - "$resources/$(plutil -extract CFBundleIconFile raw "$plist")" <<'PY'
import sys

from PIL import Image

with Image.open(sys.argv[1]) as image:
    icon = image.convert("RGBA")
assert icon.size == (1024, 1024), f"expected a 1024px app icon, got {icon.size}"

def close(actual, expected):
    return all(abs(a - b) <= 3 for a, b in zip(actual, expected))

checks = [
    ((430, 512), (237, 237, 239, 255), "the light half of the Seam mark"),
    ((620, 512), (141, 147, 245, 255), "the accent half of the Seam mark"),
    ((512, 512), (28, 28, 34, 255), "the gap between the mark halves"),
    ((20, 20), (0, 0, 0, 0), "the transparent corner outside the icon tile"),
]
for point, expected, label in checks:
    actual = icon.getpixel(point)
    assert close(actual, expected), f"{label}: expected {expected} at {point}, got {actual}"
print("Installed app icon renders the Seam mark.")
PY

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
