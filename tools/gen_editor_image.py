#!/usr/bin/env python3
"""Generate the image the editor smoke test runs against.

It has to contain the thing the editor exists for: one large region peppered
with small leftover fragments that touch it. A plain shape cannot demonstrate
the fragment gesture, because there is nothing small to absorb.

Layout, 96x96:
  * white background
  * a blue disc, radius 30, centred - the "big area"
  * twelve 2x2 red speckles inside it - the "mesisch" mini areas
  * four 3x3 green speckles in the gaps, so the merge has something to show

The speckles are 2x2 rather than 1x1 so they survive `--min-area 2` and are
therefore visible in the rendered SVG: a merge that changes the label map but
not the SVG would make the end-to-end test unable to see it.
"""

import os
import struct
import zlib

W = H = 96
CX = CY = 48
R = 30

BG = (250, 250, 250, 255)
DISC = (30, 90, 200, 255)
FRAG = (200, 60, 60, 255)
GAP = (40, 150, 90, 255)

# Offsets from the centre. Nothing at (0, 0): the smoke test clicks the middle
# to select the disc, and a speckle there would steal the click.
SPECKLES_2 = [
    (-15, 0), (15, 0), (0, -15), (0, 15),
    (-10, -10), (10, 10), (-10, 10), (10, -10),
    (-20, 6), (20, -6), (6, 20), (-6, -20),
]
SPECKLES_3 = [(-21, -12), (21, 12), (-12, 21), (12, -21)]


def main():
    px = [[BG for _ in range(W)] for _ in range(H)]

    for y in range(H):
        for x in range(W):
            if (x - CX) ** 2 + (y - CY) ** 2 <= R * R:
                px[y][x] = DISC

    for (dx, dy) in SPECKLES_2:
        for yy in range(2):
            for xx in range(2):
                x, y = CX + dx + xx, CY + dy + yy
                if 0 <= x < W and 0 <= y < H:
                    px[y][x] = FRAG

    for (dx, dy) in SPECKLES_3:
        for yy in range(3):
            for xx in range(3):
                x, y = CX + dx + xx, CY + dy + yy
                if 0 <= x < W and 0 <= y < H:
                    px[y][x] = GAP

    raw = bytearray()
    for y in range(H):
        raw.append(0)  # filter: none
        for x in range(W):
            raw.extend(px[y][x])

    def chunk(tag, data):
        out = struct.pack(">I", len(data)) + tag + data
        return out + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(bytes(raw), 9))
    png += chunk(b"IEND", b"")

    here = os.path.dirname(os.path.abspath(__file__))
    out_dir = os.path.join(os.path.dirname(here), "testdata", "editor")
    os.makedirs(out_dir, exist_ok=True)
    path = os.path.join(out_dir, "fragments.png")
    with open(path, "wb") as fh:
        fh.write(png)
    print("wrote %s (%dx%d, %d bytes)" % (path, W, H, len(png)))
    print("  1 disc, %d small fragments, %d larger gaps"
          % (len(SPECKLES_2), len(SPECKLES_3)))


if __name__ == "__main__":
    main()
