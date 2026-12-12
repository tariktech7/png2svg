"""Hard-edged (aliased) test shapes for measuring smoothness.

These are deliberately *not* anti-aliased: the boundary is a pure pixel
staircase, which is the worst case for a vectoriser and the fairest way to
compare the polygon and spline backends.

Writes into testdata/smooth/.
"""

import math
import os
import struct
import sys
import zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import gen_test_images as G  # noqa: E402

OUT = os.path.normpath(
    os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "testdata", "smooth")
)

BG = (250, 250, 250, 255)


def write_rgba(path, w, h, get):
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        for x in range(w):
            raw += bytes(get(x, y))
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    data = b"\x89PNG\r\n\x1a\n" + G.chunk(b"IHDR", ihdr)
    data += G.chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + G.chunk(b"IEND", b"")
    open(path, "wb").write(data)


def main():
    os.makedirs(OUT, exist_ok=True)

    # 1. A single crisp disc: the classic "my circle has ugly edges" case.
    def disc(x, y):
        if G.sdf_circle(x + 0.5, y + 0.5, 64, 64, 50) < 0:
            return (30, 90, 200, 255)
        return BG

    write_rgba(os.path.join(OUT, "disc.png"), 128, 128, disc)

    # 2. Concentric rings: many curved boundaries, incl. holes.
    def rings(x, y):
        d = math.hypot(x + 0.5 - 64, y + 0.5 - 64)
        if d <= 56 and d > 46:
            return (30, 90, 200, 255)
        if d <= 36 and d > 26:
            return (200, 60, 60, 255)
        if d <= 16:
            return (40, 150, 90, 255)
        return BG

    write_rgba(os.path.join(OUT, "rings.png"), 128, 128, rings)

    # 3. A rotated rounded rectangle: straight runs plus tight arcs.
    def rounded(x, y):
        px, py = x + 0.5 - 64, y + 0.5 - 64
        ang = math.radians(20.0)
        rx = px * math.cos(ang) + py * math.sin(ang)
        ry = -px * math.sin(ang) + py * math.cos(ang)
        w, h, r = 52.0, 30.0, 18.0
        qx = abs(rx) - (w - r)
        qy = abs(ry) - (h - r)
        d = math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - r
        if d < 0:
            return (120, 60, 190, 255)
        return BG

    write_rgba(os.path.join(OUT, "rounded.png"), 128, 128, rounded)

    for name in sorted(os.listdir(OUT)):
        p = os.path.join(OUT, name)
        print(f"  {name}: {os.path.getsize(p)} bytes")


if __name__ == "__main__":
    main()
