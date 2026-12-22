#!/usr/bin/env python3
"""Count light pixels (every channel 170 or more) and dark ones (none above 130)
in a rectangle of a PNG, and the rectangle's pixels: "LIGHT DARK TOTAL".

Usage: pixels.py FILE X Y W H. Only 8-bit RGB and RGBA, as the lab's
screenshot tools write.
"""

import struct
import sys
import zlib
from pathlib import Path


def decode(path: str) -> tuple[int, int, int, bytes]:
    """Width, height, bytes per pixel and the unfiltered scanlines."""
    data = Path(path).read_bytes()
    pos, idat = 8, b""
    width = height = depth = kind = 0
    while pos < len(data):
        size, tag = struct.unpack(">I4s", data[pos : pos + 8])
        body = data[pos + 8 : pos + 8 + size]
        pos += 12 + size
        if tag == b"IHDR":
            width, height, depth, kind, _, _, interlace = struct.unpack(">IIBBBBB", body)
            if depth != 8 or kind not in (2, 6) or interlace:
                sys.exit(f"unsupported PNG: depth {depth}, type {kind}, interlace {interlace}")
        elif tag == b"IDAT":
            idat += body
    bpp = 3 if kind == 2 else 4
    raw = zlib.decompress(idat)
    stride = width * bpp
    rows, prev = [], bytearray(stride)
    for y in range(height):
        base = y * (stride + 1)
        filt, line = raw[base], bytearray(raw[base + 1 : base + 1 + stride])
        for i in range(stride):
            left = line[i - bpp] if i >= bpp else 0
            up = prev[i]
            corner = prev[i - bpp] if i >= bpp else 0
            if filt == 1:
                line[i] = (line[i] + left) & 255
            elif filt == 2:
                line[i] = (line[i] + up) & 255
            elif filt == 3:
                line[i] = (line[i] + (left + up) // 2) & 255
            elif filt == 4:
                p = left + up - corner
                best = min((abs(p - left), left), (abs(p - up), up), (abs(p - corner), corner))
                line[i] = (line[i] + best[1]) & 255
        rows.append(line)
        prev = line
    return width, height, bpp, b"".join(rows)


def main() -> None:
    """Print the light, dark and total pixel counts of the rectangle."""
    path, x, y, w, h = sys.argv[1], *map(int, sys.argv[2:6])
    width, height, bpp, pixels = decode(path)
    light = dark = total = 0
    for row in range(max(y, 0), min(y + h, height)):
        base = row * width * bpp
        for col in range(max(x, 0), min(x + w, width)):
            at = base + col * bpp
            rgb = pixels[at : at + 3]
            light += min(rgb) >= 170
            dark += max(rgb) <= 130
            total += 1
    sys.stdout.write(f"{light} {dark} {total}\n")


main()
