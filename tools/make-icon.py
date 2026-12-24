"""Draws the program's icon and writes every file that carries it.

    python tools/make-icon.py            write the files
    python tools/make-icon.py sheet.png  also put all sizes on one sheet

The mark is what the program does: loose pixels on the left turn into one
smooth curve with its two anchor points. It is computed from distances to the
shapes, so no size has gaps or stairs. Below 64 px the loose pixels stay out,
they would only be dirt there, and up to 32 px the curve is thicker.

Writes assets/logo.svg, assets/icon.ico, assets/icon-256.png (the window and
the start page), assets/icon-small.png (the title bar) and the pictures of the Microsoft Store package. Needs numpy
and Pillow.
"""
import io
import os
import struct
import sys

import numpy as np
from PIL import Image

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]

# Everything in a box of 256 x 256.
TOP, MID, LOW = (56, 150, 255), (91, 108, 250), (142, 84, 246)
INSET, ROUND = 6.0, 58.0
CURVE = [(72.0, 178.0), (112.0, 60.0), (146.0, 204.0), (188.0, 80.0)]
# Loose pixels: x, y, side, strength.
PIXELS = [(36.0, 142.0, 17.0, 0.55), (58.0, 120.0, 13.0, 0.34), (32.0, 108.0, 11.0, 0.22), (104.0, 200.0, 15.0, 0.42),
          (130.0, 218.0, 11.0, 0.24)]


def bezier(n=400):
    t = np.linspace(0, 1, n)[:, None]
    a, b, c, d = (np.array(p) for p in CURVE)
    return (1 - t) ** 3 * a + 3 * (1 - t) ** 2 * t * b + 3 * (1 - t) * t * t * c + t ** 3 * d


def box(x, y, cx, cy, half, r):
    """Signed distance to a rounded square."""
    qx, qy = np.abs(x - cx) - (half - r), np.abs(y - cy) - (half - r)
    return np.hypot(np.maximum(qx, 0), np.maximum(qy, 0)) + np.minimum(np.maximum(qx, qy), 0) - r


def draw(size, shown=None):
    """The icon as float RGBA (straight alpha), `size` pixels wide, with the
    details that suit a size of `shown`."""
    shown = shown or size
    small = shown <= 32
    over = 8 if size <= 64 else 4
    n = size * over
    k = 256.0 / n
    v = (np.arange(n) + 0.5) * k
    x, y = np.meshgrid(v, v)
    soft = lambda d: np.clip(0.5 - d / k, 0, 1)

    t = np.clip((x + y - 40) / 432, 0, 1)[..., None]
    lo, mi, hi = (np.array(c, float) for c in (TOP, MID, LOW))
    rgb = np.where(t < 0.5, lo + (mi - lo) * t * 2, mi + (hi - mi) * (t * 2 - 1))
    # A little light from above.
    rgb = rgb + (255 - rgb) * (0.10 * np.clip(1 - y / 150, 0, 1) ** 1.5)[..., None]

    # The distance to the curve, only in the box around it.
    lo, hi = int(50 / k), int(210 / k)
    near = np.full((hi - lo, hi - lo), 1e9)
    for p in bezier(160):
        np.minimum(near, (v[lo:hi] - p[0]) ** 2 + (v[lo:hi, None] - p[1]) ** 2, out=near)
    curve = np.full((n, n), 1e4)
    curve[lo:hi, lo:hi] = np.sqrt(near)
    wide, node = (30.0, 27.0) if shown <= 20 else (26.0, 25.0) if small else (20.0, 23.0)
    ink = soft(curve - wide / 2)
    for cx, cy in (CURVE[0], CURVE[3]):
        ink = np.maximum(ink, soft(box(x, y, cx, cy, node, 5.0)))
    ink = ink[..., None]
    rgb = rgb + (255 - rgb) * ink
    if not small:
        # The nodes are open, the way anchor points are drawn.
        for cx, cy in (CURVE[0], CURVE[3]):
            hole = soft(box(x, y, cx, cy, node - 9.5, 2.0))[..., None]
            rgb = rgb + (np.array(MID, float) - rgb) * hole
        for px, py, side, strength in PIXELS if shown >= 64 else []:
            spot = soft(box(x, y, px + side / 2, py + side / 2, side / 2, 1.5))[..., None] * strength
            rgb = rgb + (255 - rgb) * spot
    alpha = soft(box(x, y, 128, 128, 128 - (2.0 if small else INSET), ROUND))
    # Average with the alpha in, or the corners get a dark or light rim.
    pre = np.dstack([rgb * alpha[..., None], alpha])
    pre = pre.reshape(size, over, size, over, 4).mean((1, 3))
    a = pre[..., 3:]
    return np.dstack([np.where(a > 0, pre[..., :3] / np.maximum(a, 1e-9), 0), a * 255])


def image(size, shown=None):
    return Image.fromarray(np.clip(np.round(draw(size, shown)), 0, 255).astype(np.uint8), "RGBA")


def write_ico(path, pictures):
    """PNG for 256, plain bitmaps below: every Windows version reads both."""
    parts = []
    for im in pictures:
        s = im.size[0]
        if s >= 256:
            f = io.BytesIO()
            im.save(f, "PNG", optimize=True)
            parts.append((s, f.getvalue()))
            continue
        px = np.asarray(im)[::-1]
        bgra = px[..., [2, 1, 0, 3]].tobytes()
        row = ((s + 31) // 32) * 4
        bits = np.zeros((s, row * 8), np.uint8)
        bits[:, :s] = px[..., 3] == 0
        head = struct.pack("<IiiHHIIiiII", 40, s, s * 2, 1, 32, 0, len(bgra) + row * s, 0, 0, 0, 0)
        parts.append((s, head + bgra + np.packbits(bits, axis=1).tobytes()))
    at = 6 + 16 * len(parts)
    out = struct.pack("<HHH", 0, 1, len(parts))
    for s, data in parts:
        out += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(data), at)
        at += len(data)
    with open(path, "wb") as f:
        f.write(out + b"".join(d for _, d in parts))


def write_svg(path):
    hexed = lambda c: "#%02x%02x%02x" % c
    a, b, c, d = CURVE
    squares = "".join(
        f'\n  <rect x="{x:g}" y="{y:g}" width="{s:g}" height="{s:g}" rx="1.5" fill="#fff" fill-opacity="{o:g}"/>'
        for x, y, s, o in PIXELS)
    nodes = "".join(
        f'\n  <rect x="{x - 18.25:g}" y="{y - 18.25:g}" width="36.5" height="36.5" rx="3.5" fill="{hexed(MID)}"'
        f' stroke="#fff" stroke-width="9.5"/>' for x, y in (a, d))
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256">
  <defs>
    <linearGradient id="g" gradientUnits="userSpaceOnUse" x1="20" y1="20" x2="236" y2="236">
      <stop offset="0" stop-color="{hexed(TOP)}"/><stop offset="0.5" stop-color="{hexed(MID)}"/><stop offset="1" stop-color="{hexed(LOW)}"/>
    </linearGradient>
  </defs>
  <rect x="{INSET:g}" y="{INSET:g}" width="{256 - 2 * INSET:g}" height="{256 - 2 * INSET:g}" rx="{ROUND:g}" fill="url(#g)"/>{squares}
  <path d="M{a[0]:g},{a[1]:g}C{b[0]:g},{b[1]:g} {c[0]:g},{c[1]:g} {d[0]:g},{d[1]:g}" fill="none" stroke="#fff" stroke-width="20" stroke-linecap="round"/>{nodes}
</svg>
''')


def on_canvas(w, h, size):
    out = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    out.alpha_composite(image(size), ((w - size) // 2, (h - size) // 2))
    return out


def main():
    assets, store = os.path.join(ROOT, "assets"), os.path.join(ROOT, "store", "Assets")
    icons = {s: image(s) for s in SIZES}
    write_ico(os.path.join(assets, "icon.ico"), [icons[s] for s in SIZES])
    write_svg(os.path.join(assets, "logo.svg"))
    icons[256].save(os.path.join(assets, "icon-256.png"), optimize=True)
    image(128, 40).save(os.path.join(assets, "icon-small.png"), optimize=True)
    # The sizes Windows asks a package for: 100 % and the ones a sharp screen
    # and the taskbar use.
    for name, w, h, size in [("StoreLogo", 50, 50, 50), ("Square44x44Logo", 44, 44, 44),
                             ("Square150x150Logo", 150, 150, 96), ("Wide310x150Logo", 310, 150, 96)]:
        on_canvas(w, h, size).save(os.path.join(store, name + ".png"), optimize=True)
        on_canvas(w * 2, h * 2, size * 2).save(os.path.join(store, name + ".scale-200.png"), optimize=True)
    for s in (16, 24, 32, 48, 256):
        image(s).save(os.path.join(store, f"Square44x44Logo.targetsize-{s}_altform-unplated.png"), optimize=True)
    if len(sys.argv) > 1:
        sheet = Image.new("RGBA", (1560, 860), (128, 128, 128, 255))
        for row, back in enumerate([(255, 255, 255, 255), (28, 28, 30, 255)]):
            x = 10
            for s in SIZES:
                k = max(1, 160 // s)
                big = icons[s].resize((s * k, s * k), Image.NEAREST)
                tile = Image.new("RGBA", big.size, back)
                tile.alpha_composite(big)
                sheet.paste(tile, (x, 10 + row * 420))
                real = Image.new("RGBA", (s, s), back)
                real.alpha_composite(icons[s])
                sheet.paste(real, (x, 280 + row * 420))
                x += big.size[0] + 10
        sheet.convert("RGB").save(sys.argv[1])


if __name__ == "__main__":
    main()
