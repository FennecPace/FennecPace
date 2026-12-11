#!/usr/bin/env python3
"""Cut the fox out of the app icon for the Android icon layers.

Usage: fox_layers.py ICON.png FOX.png

ICON.png is assets/logo/fennecpace-fox-icon.png: the fox on a dark tile. The tile is turned into
transparency (brightness above the tile becomes coverage, the colour is un-mixed from the tile).
FOX.png is the coloured fox, cropped to it. Prints the tile colour as #rrggbb. Standard library
only.
"""

import os
import struct
import sys
import zlib

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../packaging/icons"))
from make_ico import read_png_rgba  # noqa: E402

# Brightness (0 to 1) at which a pixel counts as fully fox.
FULL = 0.5
# Brightness above the tile that is still tile (its gradient and noise).
FLOOR = 0.03
# Transparent margin around the fox, in source pixels.
PAD = 4


def write_png(path, width, height, rows):
    def chunk(kind, body):
        data = kind + body
        return struct.pack(">I", len(body)) + data + struct.pack(">I", zlib.crc32(data))

    raw = b"".join(b"\x00" + bytes(row) for row in rows)
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n")
        f.write(chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)))
        f.write(chunk(b"IDAT", zlib.compress(raw, 9)))
        f.write(chunk(b"IEND", b""))


def main():
    icon, fox_path = sys.argv[1:3]
    width, height, rows = read_png_rgba(icon)

    # Tile colour: the middle of the top band, well inside the tile and clear of the fox.
    x, y = width // 2, height // 10
    tile = rows[y][x * 4 : x * 4 + 3]
    base = max(tile) / 255 + FLOOR

    fox = []
    left, top, right, bottom = width, height, -1, -1
    for y, row in enumerate(rows):
        out = bytearray(width * 4)
        for x in range(width):
            r, g, b, a = row[x * 4 : x * 4 + 4]
            cover = min(1.0, max(0.0, (max(r, g, b) / 255 - base) / (FULL - base))) * a / 255
            if cover <= 0:
                continue
            o = x * 4
            for i, (c, t) in enumerate(zip((r, g, b), tile)):
                out[o + i] = min(255, max(0, round((c - (1 - cover) * t) / cover)))
            out[o + 3] = round(cover * 255)
            if cover >= 0.5:
                left, right = min(left, x), max(right, x)
                top, bottom = min(top, y), max(bottom, y)
        fox.append(out)
    if right < 0:
        raise SystemExit(f"{icon}: no fox found")

    left, top = max(0, left - PAD), max(0, top - PAD)
    right, bottom = min(width - 1, right + PAD), min(height - 1, bottom + PAD)
    w, h = right - left + 1, bottom - top + 1
    write_png(fox_path, w, h, [r[left * 4 : (right + 1) * 4] for r in fox[top : bottom + 1]])
    print("#%02x%02x%02x" % tuple(tile))


if __name__ == "__main__":
    main()
