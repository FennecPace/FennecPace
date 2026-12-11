#!/usr/bin/env bash
# Regenerates the derived icons in this directory from assets/logo/: fennecpace-fox-icon-neon.png
# for 64 px and up, fennecpace-fox-mark.svg (the fox as one path) for 32 and 48 px and
# fennecpace-fox-head.svg (its head alone) for 16 and 24 px.
# Run it after the logo changes and commit the results; package builds only copy these files.
#
# Small sizes (file lists, task bars, title bars) get their own drawing: the border, the glow and
# the thin lines of the picture turn to mush below 64 px. There the fox alone fills a plain dark
# tile, drawn from the vector so its edges stay sharp.
#
# The source is a 1040 px square picture with an opaque black background around the tile. Desktops
# do not mask icons, so the outer 40 px are cropped away (the tile fills more of small sizes) and
# the corners are cut round to let the icon sit on any panel colour.
#
# Needs `resvg` (https://github.com/linebender/resvg, prebuilt binaries on its release page;
# set RESVG=/path/to/resvg if it is not on PATH) and python3.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source="$here/../../assets/logo/fennecpace-fox-icon-neon.png"
resvg="${RESVG:-resvg}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# The picture is embedded as a data URI, so the SVG renders the same wherever it is written.
{
  printf '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" '
  printf 'viewBox="40 40 960 960" width="960" height="960">'
  printf '<clipPath id="tile"><rect x="40" y="40" width="960" height="960" rx="210"/></clipPath>'
  printf '<image width="1040" height="1040" clip-path="url(#tile)" xlink:href="data:image/png;base64,'
  base64 -w0 "$source"
  printf '"/></svg>'
} >"$work/icon.svg"

# The small icons: a 100 unit tile in the tile colour of the app icon, the drawing WIDTH units
# wide in the logo's lime, centred. small WIDTH SOURCE.svg OUT.svg
small() {
  python3 -I - "$1" "$2" "$3" <<'PY'
import re
import sys

width, source, target = float(sys.argv[1]), sys.argv[2], sys.argv[3]
with open(source, encoding="utf-8") as f:
    svg = f.read()
box = [float(v) for v in re.search(r'viewBox="([^"]+)"', svg).group(1).split()]
path = re.search(r'<path d="([^"]+)"', svg).group(1)
height = width * box[3] / box[2]
with open(target, "w", encoding="utf-8") as f:
    f.write(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="100" height="100">'
        '<defs><linearGradient id="lime" x1="0" y1="0" x2="1" y2="1">'
        '<stop offset="0" stop-color="#b4ff2e"/><stop offset="1" stop-color="#5fe016"/>'
        "</linearGradient></defs>"
        '<rect width="100" height="100" rx="20" fill="#131517"/>'
        f'<svg x="{(100 - width) / 2}" y="{(100 - height) / 2}" width="{width}" height="{height}" '
        f'viewBox="{box[0]} {box[1]} {box[2]} {box[3]}">'
        f'<path d="{path}" fill="url(#lime)" fill-rule="evenodd"/></svg></svg>'
    )
PY
}

logo="$here/../../assets/logo"
# The whole fox from 32 px up; at 16 and 24 px its motion lines merge, so only the head is drawn.
small 92 "$logo/fennecpace-fox-mark.svg" "$work/small-fox.svg"
small 84 "$logo/fennecpace-fox-head.svg" "$work/small-head.svg"

for size in 16 24 32 48 64 128 256 512; do
  mkdir -p "$here/hicolor/${size}x${size}"
  if [ "$size" -lt 32 ]; then
    drawing="$work/small-head.svg"
  elif [ "$size" -lt 64 ]; then
    drawing="$work/small-fox.svg"
  else
    drawing="$work/icon.svg"
  fi
  "$resvg" -w "$size" -h "$size" "$drawing" "$here/hicolor/${size}x${size}/fennecpace.png"
done

python3 "$here/make_ico.py" "$here/fennecpace.ico" \
  "$here"/hicolor/{16x16,24x24,32x32,48x48,64x64,256x256}/fennecpace.png
