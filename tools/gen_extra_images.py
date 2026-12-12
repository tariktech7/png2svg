"""Extra decoder coverage: 16-bit RGB, 8-bit gray+alpha, tRNS colour key,
plus a large image for timing.  Writes into testdata/extra."""

import os
import struct
import sys
import zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import gen_test_images as G  # noqa: E402

OUT = os.path.normpath(
    os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "testdata", "extra")
)


def finish(path, w, h, depth, ctype, raw, extra=b""):
    ihdr = struct.pack(">IIBBBBB", w, h, depth, ctype, 0, 0, 0)
    data = b"\x89PNG\r\n\x1a\n" + G.chunk(b"IHDR", ihdr) + extra
    data += G.chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + G.chunk(b"IEND", b"")
    open(path, "wb").write(data)


def write_rgb16(path, w, h, get_rgb16):
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        for x in range(w):
            for v in get_rgb16(x, y):
                raw += struct.pack(">H", v & 0xFFFF)
    finish(path, w, h, 16, 2, raw)


def write_gray_alpha8(path, w, h, get_ga):
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        for x in range(w):
            g, a = get_ga(x, y)
            raw += bytes((g & 0xFF, a & 0xFF))
    finish(path, w, h, 8, 4, raw)


def write_rgb8_trns(path, w, h, get_rgb, key):
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        for x in range(w):
            raw += bytes(get_rgb(x, y))
    trns = G.chunk(b"tRNS", struct.pack(">HHH", *key))
    finish(path, w, h, 8, 2, raw, extra=trns)


def main():
    os.makedirs(OUT, exist_ok=True)

    # 16-bit RGB: a red square on a blue field
    def rgb16(x, y):
        if 20 <= x < 80 and 20 <= y < 80:
            return (0xFFFF, 0x2000, 0x2000)
        return (0x0000, 0x0000, 0xFFFF)

    write_rgb16(os.path.join(OUT, "rgb16.png"), 100, 100, rgb16)

    # 8-bit gray + alpha: an opaque dark disc, everything else transparent
    def ga(x, y):
        px, py = x + 0.5, y + 0.5
        if G.sdf_circle(px, py, 48, 48, 34) < 0:
            return (30, 255)
        return (30, 0)

    write_gray_alpha8(os.path.join(OUT, "gray-alpha.png"), 96, 96, ga)

    # 8-bit RGB with a colour key: pure magenta means transparent
    def rgb8(x, y):
        px, py = x + 0.5, y + 0.5
        if G.sdf_box(px, py, 16, 16, 80, 80) < 0:
            return (20, 160, 90)
        return (255, 0, 255)

    write_rgb8_trns(os.path.join(OUT, "rgb-trns.png"), 96, 96, rgb8, (255, 0, 255))

    # Large RGBA image for timing
    def big(x, y):
        return G.logo_pixel(x % 256, y % 256)

    G.write_rgba(os.path.join(OUT, "big-1600.png"), 1600, 1600, big)

    for name in sorted(os.listdir(OUT)):
        p = os.path.join(OUT, name)
        print(f"  {name}: {os.path.getsize(p)} bytes")


if __name__ == "__main__":
    main()
