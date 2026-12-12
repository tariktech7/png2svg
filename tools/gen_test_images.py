"""Generates deterministic test PNGs for png2svg (pure stdlib, no Pillow).

Covers: RGBA, Adam7 interlacing, 8-bit grayscale, indexed colour with 4-bit
palette, plus anti-aliased artwork that exercises colour quantisation.

The pixel functions are module level so that tools/verify_svg.py can rebuild
the exact expected raster without needing a PNG decoder.
"""

import math
import os
import struct
import zlib

OUT = os.path.normpath(
    os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "testdata")
)

# ---------------------------------------------------------------- PNG I/O ---


def chunk(tag: bytes, data: bytes) -> bytes:
    return (
        struct.pack(">I", len(data))
        + tag
        + data
        + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
    )


def passes_for(w, h, interlace):
    if interlace == 0:
        return [(0, 0, 1, 1, w, h)]
    X0 = [0, 4, 0, 2, 0, 1, 0]
    Y0 = [0, 0, 4, 0, 2, 0, 1]
    DX = [8, 8, 4, 4, 2, 2, 1]
    DY = [8, 8, 8, 4, 4, 2, 2]
    out = []
    for p in range(7):
        x0, y0, dx, dy = X0[p], Y0[p], DX[p], DY[p]
        if w <= x0 or h <= y0:
            continue
        pw = (w - x0 + dx - 1) // dx
        ph = (h - y0 + dy - 1) // dy
        if pw and ph:
            out.append((x0, y0, dx, dy, pw, ph))
    return out


def _finish(path, w, h, bit_depth, colour_type, idat_raw, extra_chunks=b"", interlace=0):
    ihdr = struct.pack(">IIBBBBB", w, h, bit_depth, colour_type, 0, 0, interlace)
    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + extra_chunks
    data += chunk(b"IDAT", zlib.compress(bytes(idat_raw), 9)) + chunk(b"IEND", b"")
    with open(path, "wb") as fh:
        fh.write(data)


def write_rgba(path, w, h, get_pixel, interlace=0):
    raw = bytearray()
    for (x0, y0, dx, dy, pw, ph) in passes_for(w, h, interlace):
        for j in range(ph):
            raw.append(0)
            for i in range(pw):
                r, g, b, a = get_pixel(x0 + i * dx, y0 + j * dy)
                raw += bytes((r, g, b, a))
    _finish(path, w, h, 8, 6, raw, interlace=interlace)


def write_gray8(path, w, h, get_value):
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        for x in range(w):
            raw.append(get_value(x, y) & 0xFF)
    _finish(path, w, h, 8, 0, raw)


def write_indexed4(path, w, h, get_index, palette, trns=None):
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        row = bytearray((w + 1) // 2)
        for x in range(w):
            v = get_index(x, y) & 0x0F
            if x % 2 == 0:
                row[x // 2] |= v << 4
            else:
                row[x // 2] |= v
        raw += row
    plte = chunk(b"PLTE", b"".join(bytes(c) for c in palette))
    if trns:
        plte += chunk(b"tRNS", bytes(trns))
    _finish(path, w, h, 4, 3, raw, extra_chunks=plte)


# ---------------------------------------------------------------- shapes ----


def sdf_circle(px, py, cx, cy, r):
    return math.hypot(px - cx, py - cy) - r


def sdf_ring(px, py, cx, cy, r, inner):
    d = math.hypot(px - cx, py - cy)
    return max(inner - d, d - r)


def sdf_box(px, py, x0, y0, x1, y1):
    return max(x0 - px, px - x1, y0 - py, py - y1)


def sdf_triangle(px, py, a, b, c):
    """Negative inside, positive outside."""
    pts = [a, b, c]

    def cross(p, q):
        return (q[0] - p[0]) * (py - p[1]) - (q[1] - p[1]) * (px - p[0])

    d = [cross(pts[0], pts[1]), cross(pts[1], pts[2]), cross(pts[2], pts[0])]
    scale = max(1.0, math.hypot(b[0] - a[0], b[1] - a[1]))
    if any(v < 0 for v in d) and any(v > 0 for v in d):
        return max(abs(v) for v in d) / scale
    return -min(abs(v) for v in d) / scale


# ------------------------------------------------------------ test scenes ---

LOGO_SHAPES = [
    (lambda x, y: sdf_ring(x, y, 78, 92, 58, 26), (222, 76, 84)),
    (lambda x, y: sdf_box(x, y, 150, 40, 226, 116), (58, 120, 196)),
    (lambda x, y: sdf_triangle(x, y, (76, 200), (132, 200), (104, 150)), (94, 168, 108)),
    (lambda x, y: sdf_circle(x, y, 186, 186, 34), (240, 186, 60)),
]

PALETTE4 = [(20, 30, 60), (230, 90, 70), (70, 170, 120), (245, 205, 90)]
PALETTE4_TRNS = [0, 255, 255, 255]


def logo_pixel(x, y):
    px, py = x + 0.5, y + 0.5
    best_d = 1e9
    best = None
    for sdf, colour in LOGO_SHAPES:
        d = sdf(px, py)
        if d < best_d:
            best_d = d
            best = colour
    if best is None or best_d > 0.5:
        return (0, 0, 0, 0)
    cov = min(1.0, max(0.0, 0.5 - best_d))
    if cov <= 0.0:
        return (0, 0, 0, 0)
    return (best[0], best[1], best[2], int(round(cov * 255)))


def icon_gray(x, y):
    px, py = x + 0.5, y + 0.5
    inside = sdf_box(px, py, 12, 12, 116, 116) < 0 and not (
        sdf_box(px, py, 28, 28, 100, 100) < 0 and (px < 50 or py < 50)
    )
    return 20 if inside else 245


def palette_index(x, y):
    px, py = x + 0.5, y + 0.5
    if sdf_circle(px, py, 48, 48, 40) < 0:
        return 1
    if sdf_box(px, py, 10, 60, 86, 90) < 0:
        return 2
    if sdf_triangle(px, py, (10, 10), (86, 10), (48, 56)) < 0:
        return 3
    return 0


def gradient_pixel(x, y):
    r = int(255 * x / 255)
    g = int(255 * y / 255)
    b = int(255 * (1 - (x + y) / 510))
    return (r, g, b, 255)


def main():
    os.makedirs(OUT, exist_ok=True)
    write_rgba(os.path.join(OUT, "logo.png"), 256, 256, logo_pixel)
    write_rgba(os.path.join(OUT, "logo-interlaced.png"), 256, 256, logo_pixel, interlace=1)
    write_gray8(os.path.join(OUT, "icon-gray.png"), 128, 128, icon_gray)
    write_indexed4(
        os.path.join(OUT, "palette4.png"), 96, 96, palette_index, PALETTE4, PALETTE4_TRNS
    )
    write_rgba(os.path.join(OUT, "gradient.png"), 256, 256, gradient_pixel)

    for name in sorted(os.listdir(OUT)):
        p = os.path.join(OUT, name)
        print(f"  {name}: {os.path.getsize(p)} bytes")
    print("testdata written to", OUT)


if __name__ == "__main__":
    main()
