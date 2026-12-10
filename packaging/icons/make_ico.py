#!/usr/bin/env python3
"""Pack square RGBA PNG files into one Windows .ico file.

Usage: make_ico.py OUT.ico IN-16.png IN-32.png ... IN-256.png

Sizes below 256 are stored as 32-bit BMP entries (read by every Windows version and every
resource tool); the 256 px image is stored as PNG, which Windows Vista and later expect for that
size. Only 8-bit RGBA, non-interlaced PNG input is supported (what resvg writes). Standard library
only.
"""

import struct
import sys
import zlib


def read_png_rgba(path):
    """Return (width, height, rows) with rows as lists of RGBA bytes, top row first."""
    with open(path, "rb") as f:
        data = f.read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{path}: not a PNG file")
    pos, idat, width, height = 8, b"", 0, 0
    while pos < len(data):
        (length,) = struct.unpack(">I", data[pos : pos + 4])
        kind = data[pos + 4 : pos + 8]
        body = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if kind == b"IHDR":
            width, height, depth, colour, _, _, interlace = struct.unpack(">IIBBBBB", body)
            if depth != 8 or colour != 6 or interlace != 0:
                raise ValueError(f"{path}: need 8-bit RGBA, non-interlaced")
        elif kind == b"IDAT":
            idat += body
        elif kind == b"IEND":
            break
    raw = zlib.decompress(idat)
    stride = width * 4
    rows, prev = [], bytearray(stride)
    for y in range(height):
        start = y * (stride + 1)
        filt = raw[start]
        line = bytearray(raw[start + 1 : start + 1 + stride])
        for i in range(stride):
            a = line[i - 4] if i >= 4 else 0
            b = prev[i]
            c = prev[i - 4] if i >= 4 else 0
            if filt == 1:
                line[i] = (line[i] + a) & 0xFF
            elif filt == 2:
                line[i] = (line[i] + b) & 0xFF
            elif filt == 3:
                line[i] = (line[i] + ((a + b) >> 1)) & 0xFF
            elif filt == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pred = a if pa <= pb and pa <= pc else (b if pb <= pc else c)
                line[i] = (line[i] + pred) & 0xFF
            elif filt != 0:
                raise ValueError(f"{path}: bad PNG filter {filt}")
        rows.append(bytes(line))
        prev = line
    return width, height, rows


def bmp_entry(width, height, rows):
    """32-bit BGRA DIB as stored inside an .ico: double height, bottom-up, empty AND mask."""
    header = struct.pack("<IiiHHIIiiII", 40, width, height * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    pixels = bytearray()
    for row in reversed(rows):
        for x in range(width):
            r, g, b, a = row[x * 4 : x * 4 + 4]
            pixels += bytes((b, g, r, a))
    mask_stride = ((width + 31) // 32) * 4
    return header + bytes(pixels) + bytes(mask_stride * height)


def main(argv):
    if len(argv) < 3:
        sys.exit(__doc__)
    out, inputs = argv[1], argv[2:]
    images = []
    for path in inputs:
        width, height, rows = read_png_rgba(path)
        if width != height or width > 256:
            raise ValueError(f"{path}: need a square image of at most 256 px")
        if width == 256:
            with open(path, "rb") as f:
                blob = f.read()
        else:
            blob = bmp_entry(width, height, rows)
        images.append((width, blob))
    images.sort(key=lambda item: item[0])
    offset = 6 + 16 * len(images)
    head = struct.pack("<HHH", 0, 1, len(images))
    entries, blobs = b"", b""
    for size, blob in images:
        dim = 0 if size == 256 else size
        entries += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(blob), offset)
        offset += len(blob)
        blobs += blob
    with open(out, "wb") as f:
        f.write(head + entries + blobs)


if __name__ == "__main__":
    main(sys.argv)
