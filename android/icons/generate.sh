#!/usr/bin/env bash
# Regenerates the icons of the Android app from assets/logo/: fennecpace-fox-icon.png (the fox on
# its dark tile), fennecpace-fox-mark.svg (the fox as one single-colour path) and
# fennecpace-fox-head.svg (its head alone, for the status bar). Run it after
# the logo changes and commit the results; app builds only use the generated files.
#
# - The adaptive launcher icon (android/app/src/main/res/mipmap-anydpi/ic_launcher.xml) has three
#   layers: a solid background colour (res/values/ic_launcher.xml, the tile colour that this
#   script prints), the coloured fox as foreground (fox_layers.py cuts it out of the tile) and
#   the mark as monochrome layer for themed icons (Android 13+ uses only its alpha). The layers
#   are 108 dp squares; launchers mask them and only the centre 66 dp circle is always visible,
#   so the fox is 58 dp wide in both.
# - The status bar icon of the run notification (res/drawable/ic_stat_run.xml): the head in
#   white, 22 dp wide in a 24 dp square (the whole fox's motion lines merge at that size). The
#   system uses only its alpha.
#
# Needs `resvg` (https://github.com/linebender/resvg, prebuilt binaries on its release page;
# set RESVG=/path/to/resvg if it is not on PATH) and python3.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
icon="$here/../../assets/logo/fennecpace-fox-icon.png"
res="$here/../app/src/main/res"
resvg="${RESVG:-resvg}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

tile="$(python3 "$here/fox_layers.py" "$icon" "$work/fox.png")"
echo "tile colour for res/values/ic_launcher.xml: $tile"

# wrap PICTURE.png CANVAS WIDTH OUT.svg: the picture WIDTH dp wide, centred in a CANVAS dp square.
# Embedded as a data URI, so the SVG renders the same wherever it is written.
wrap() {
  python3 -I - "$1" "$2" "$3" "$4" <<'PY'
import base64
import struct
import sys

picture, canvas, width, target = sys.argv[1], float(sys.argv[2]), float(sys.argv[3]), sys.argv[4]
with open(picture, "rb") as f:
    data = f.read()
w, h = struct.unpack(">II", data[16:24])
height = width * h / w
with open(target, "w", encoding="utf-8") as f:
    f.write(
        '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" '
        f'viewBox="0 0 {canvas} {canvas}" width="{canvas}" height="{canvas}">'
        f'<image x="{(canvas - width) / 2}" y="{(canvas - height) / 2}" width="{width}" '
        f'height="{height}" xlink:href="data:image/png;base64,{base64.b64encode(data).decode()}"/>'
        "</svg>"
    )
PY
}

wrap "$work/fox.png" 108 58 "$work/foreground.svg"

# Pixels per dp at each density: mdpi 1x, hdpi 1.5x, xhdpi 2x, xxhdpi 3x, xxxhdpi 4x.
for entry in mdpi:2 hdpi:3 xhdpi:4 xxhdpi:6 xxxhdpi:8; do
  density="${entry%%:*}"
  half="${entry##*:}"
  mkdir -p "$res/mipmap-$density"
  px=$((108 * half / 2))
  "$resvg" -w "$px" -h "$px" "$work/foreground.svg" "$res/mipmap-$density/ic_launcher_foreground.png"
done

# The mark and the head as vector drawables: the path, WIDTH dp wide, centred in a CANVAS dp square.
python3 -I - "$here/../../assets/logo" "$res/drawable" <<'PY'
import re
import sys

logo, target = sys.argv[1], sys.argv[2]


def drawable(name, comment, file, canvas, width):
    source = f"{logo}/{file}"
    with open(source, encoding="utf-8") as f:
        svg = f.read()
    box = [float(v) for v in re.search(r'viewBox="([^"]+)"', svg).group(1).split()]
    path = re.search(r'<path d="([^"]+)"', svg).group(1)
    if "evenodd" not in svg:
        raise SystemExit(f"{source}: expected an even-odd path")
    scale = width / box[2]
    x = (canvas - width) / 2 - box[0] * scale
    y = (canvas - box[3] * scale) / 2 - box[1] * scale
    with open(f"{target}/{name}.xml", "w", encoding="utf-8") as f:
        f.write(
            '<?xml version="1.0" encoding="utf-8"?>\n'
            f"<!-- {comment} Written by android/icons/generate.sh from\n"
            f"     assets/logo/{file}; do not edit. -->\n"
            '<vector xmlns:android="http://schemas.android.com/apk/res/android"\n'
            f'    android:width="{canvas}dp"\n'
            f'    android:height="{canvas}dp"\n'
            f'    android:viewportWidth="{canvas}"\n'
            f'    android:viewportHeight="{canvas}">\n'
            "    <group\n"
            f'        android:scaleX="{scale:.5f}"\n'
            f'        android:scaleY="{scale:.5f}"\n'
            f'        android:translateX="{x:.3f}"\n'
            f'        android:translateY="{y:.3f}">\n'
            "        <path\n"
            '            android:fillColor="#FFFFFFFF"\n'
            '            android:fillType="evenOdd"\n'
            f'            android:pathData="{path}" />\n'
            "    </group>\n"
            "</vector>\n"
        )


drawable(
    "ic_stat_run",
    "Status bar icon of the run notification: the fox's head in white (the system tints it).",
    "fennecpace-fox-head.svg",
    24,
    22,
)
drawable(
    "ic_launcher_monochrome",
    "Monochrome layer of the launcher icon (themed icons).",
    "fennecpace-fox-mark.svg",
    108,
    58,
)
PY
