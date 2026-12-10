#!/usr/bin/env bash
# Regenerates the launcher icon layers of the Android app from assets/logo/fennecpace-mark.svg.
# Run it after the logo changes and commit the results; app builds only use the PNG files.
#
# The adaptive icon (android/app/src/main/res/mipmap-anydpi/ic_launcher.xml) has three layers:
# a solid background colour (res/values/ic_launcher.xml), the mark as foreground and the same
# mark as monochrome layer for themed icons (Android 13+ uses only its alpha). The layers are
# 108 dp squares; launchers mask them and only the centre 66 dp circle is always visible, so the
# mark is scaled to 56 dp wide (its corners stay inside that circle). The monochrome layer
# reuses the foreground PNG.
#
# Needs `resvg` (https://github.com/linebender/resvg, prebuilt binaries on its release page;
# set RESVG=/path/to/resvg if it is not on PATH) and python3.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
mark="$here/../../assets/logo/fennecpace-mark.svg"
res="$here/../app/src/main/res"
resvg="${RESVG:-resvg}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# The mark is drawn in a 120 unit box. It is scaled to 64 dp and centred in the 108 dp layer.
python3 -I - "$mark" "$work/foreground.svg" <<'PY'
import re
import sys

source, target = sys.argv[1], sys.argv[2]
with open(source, encoding="utf-8") as f:
    svg = f.read()
inner = re.sub(r"^\s*<svg[^>]*>", "", svg, count=1)
inner = re.sub(r"</svg>\s*$", "", inner, count=1)
size, offset = 64, (108 - 64) / 2
with open(target, "w", encoding="utf-8") as f:
    f.write(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 108 108" width="108" height="108">'
        f'<svg x="{offset}" y="{offset}" width="{size}" height="{size}" viewBox="0 0 120 120">'
        f"{inner}</svg></svg>"
    )
PY

# 108 dp at each density: mdpi 1x, hdpi 1.5x, xhdpi 2x, xxhdpi 3x, xxxhdpi 4x.
for entry in mdpi:108 hdpi:162 xhdpi:216 xxhdpi:324 xxxhdpi:432; do
  density="${entry%%:*}"
  px="${entry##*:}"
  dir="$res/mipmap-$density"
  mkdir -p "$dir"
  "$resvg" -w "$px" -h "$px" "$work/foreground.svg" "$dir/ic_launcher_foreground.png"
done
