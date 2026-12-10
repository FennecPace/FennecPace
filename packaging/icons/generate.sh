#!/usr/bin/env bash
# Regenerates the derived icons in this directory from assets/logo/fennecpace-icon.svg.
# Run it after the logo changes and commit the results; package builds only copy these files.
#
# Needs `resvg` (https://github.com/linebender/resvg, prebuilt binaries on its release page;
# set RESVG=/path/to/resvg if it is not on PATH) and python3.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
svg="$here/../../assets/logo/fennecpace-icon.svg"
resvg="${RESVG:-resvg}"

for size in 16 24 32 48 64 128 256 512; do
  mkdir -p "$here/hicolor/${size}x${size}"
  "$resvg" -w "$size" -h "$size" "$svg" "$here/hicolor/${size}x${size}/fennecpace.png"
done

python3 "$here/make_ico.py" "$here/fennecpace.ico" \
  "$here"/hicolor/{16x16,24x24,32x32,48x48,64x64,256x256}/fennecpace.png
