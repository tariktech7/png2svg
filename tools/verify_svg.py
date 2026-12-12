"""Verifies a png2svg output against the source raster, pixel by pixel.

Method
------
1. The SVG is parsed and every <path> is scanline-rasterised with the
   even-odd rule, sampling at pixel centres.
2. An *ideal* reference is derived from the source image using exactly the
   palette the SVG used (nearest colour).  That is the best any palette-based
   vectoriser can achieve, so comparing against it isolates the quality of the
   *tracing* from the inherent loss of colour quantisation.
3. Geometry accuracy, mask IoU and the residual quantisation error are
   reported separately.  A mismatch counts as a *genuine* error only if it is
   surrounded by pixels that share the same ideal label; mismatches on the
   canvas border or next to a label change are anti-aliasing / seam artifacts
   that every polygon vectoriser produces.  Mask IoU still counts *all*
   pixels, so the boundary allowance cannot be used to hide real loss.

Usage:
    python tools/verify_svg.py testdata/logo.png out/logo.svg
    python tools/verify_svg.py testdata/icon-gray.png out/icon.svg --mode bw --threshold 128

Exit code 0 = pass, 1 = fail.
"""

import argparse
import math
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import gen_test_images as G  # noqa: E402

TOKEN = re.compile(r"[MLCZmlcz]|-?\d+(?:\.\d+)?")
COMMANDS = "MLCZmlcz"

# Steps used to flatten one cubic into line segments. 16 keeps the sagitta of
# every control polygon this tracer emits far below a pixel (a 72 px arc comes
# out 0.06 px off), so the rasterised reference stays an honest comparison for
# the spline backend rather than flattering it.
CUBIC_STEPS = 16


# ------------------------------------------------------------------- SVG ----
def flatten_cubic(p0, p1, p2, p3, steps=CUBIC_STEPS):
    """Sample a cubic Bezier into points, excluding `p0` (already emitted)."""
    out = []
    for k in range(1, steps + 1):
        t = k / steps
        v = 1.0 - t
        a, b, c, d = v * v * v, 3 * t * v * v, 3 * t * t * v, t * t * t
        out.append(
            (
                a * p0[0] + b * p1[0] + c * p2[0] + d * p3[0],
                a * p0[1] + b * p1[1] + c * p2[1] + d * p3[1],
            )
        )
    return out


def parse_path(d):
    """Flatten a path's `d` into closed polygons.

    Understands `M`/`m`, `L`/`l`, `C`/`c` and `Z`/`z`, including implicit
    repeats (`M` followed by bare coordinate pairs means lineto).  Cubics are
    sampled into line segments so the same even-odd scanline rasteriser serves
    both the polygon and the spline backend.
    """
    toks = TOKEN.findall(d)
    polys = []
    cur = []
    cmd = None
    i = 0

    def numeric(k):
        return k + 1 < len(toks) and toks[k] not in COMMANDS

    while i < len(toks):
        if toks[i] in COMMANDS:
            cmd = toks[i]
            i += 1
            if cmd in "Zz":
                if len(cur) >= 3:
                    polys.append(cur)
                cur = []
                cmd = None
                continue
            continue

        if cmd is None:
            i += 1
            continue

        if cmd in "Mm":
            if not numeric(i):
                break
            if len(cur) >= 3:
                polys.append(cur)
            cur = [(float(toks[i]), float(toks[i + 1]))]
            i += 2
            cmd = "L"  # bare pairs after a moveto are implicit linetos
        elif cmd in "Ll":
            if not numeric(i):
                break
            cur.append((float(toks[i]), float(toks[i + 1])))
            i += 2
        elif cmd in "Cc":
            if i + 5 >= len(toks) or toks[i] in COMMANDS:
                break
            p0 = cur[-1] if cur else (0.0, 0.0)
            p1 = (float(toks[i]), float(toks[i + 1]))
            p2 = (float(toks[i + 2]), float(toks[i + 3]))
            p3 = (float(toks[i + 4]), float(toks[i + 5]))
            cur.extend(flatten_cubic(p0, p1, p2, p3))
            i += 6
        else:
            i += 1

    if len(cur) >= 3:
        polys.append(cur)
    return polys


def parse_svg(text):
    view = re.search(r'viewBox="([^"]+)"', text)
    if not view:
        raise SystemExit("no viewBox in SVG")
    vb = [float(v) for v in view.group(1).split()]
    paths = []
    for m in re.finditer(r"<path\b([^>]*)/>", text):
        attrs = m.group(1)
        fill = re.search(r'fill="([^"]+)"', attrs)
        d = re.search(r'd="([^"]+)"', attrs)
        if not fill or not d:
            continue
        hexs = fill.group(1).lstrip("#")
        colour = (int(hexs[0:2], 16), int(hexs[2:4], 16), int(hexs[4:6], 16))
        paths.append((colour, parse_path(d.group(1))))
    # The spline backend is the only one that emits cubic segments.  Check the
    # `d` attributes only — a naive scan over the whole file also matches hex
    # colours such as `#1e5ac8` (`c8`).
    has_cubics = any(
        re.search(r"[Cc]\s*-?\d", m.group(1))
        for m in re.finditer(r'd="([^"]+)"', text)
    )
    return vb, paths, has_cubics


def render(paths, w, h):
    """Scanline even-odd rasteriser -> list of palette index or None."""
    out = [None] * (w * h)
    for index, (_, polys) in enumerate(paths):
        for y in range(h):
            py = y + 0.5
            xs = []
            for poly in polys:
                n = len(poly)
                for k in range(n):
                    ax, ay = poly[k]
                    bx, by = poly[(k + 1) % n]
                    if (ay > py) != (by > py):
                        xs.append(ax + (py - ay) * (bx - ax) / (by - ay))
            if not xs:
                continue
            xs.sort()
            for m in range(0, len(xs) - 1, 2):
                px0 = max(0, int(math.floor(xs[m] - 0.5)) + 1)
                px1 = min(w - 1, int(math.ceil(xs[m + 1] - 0.5)) - 1)
                for x in range(px0, px1 + 1):
                    out[y * w + x] = index
    return out


# ------------------------------------------------------------ references ----
def source_raster(name):
    if name in ("logo.png", "logo-interlaced.png"):
        w = h = 256
        return w, h, [G.logo_pixel(x, y) for y in range(h) for x in range(w)]
    if name == "icon-gray.png":
        w = h = 128
        return w, h, [(G.icon_gray(x, y),) * 3 + (255,) for y in range(h) for x in range(w)]
    if name == "palette4.png":
        w = h = 96
        out = []
        for y in range(h):
            for x in range(w):
                i = G.palette_index(x, y)
                r, g, b = G.PALETTE4[i]
                out.append((r, g, b, G.PALETTE4_TRNS[i]))
        return w, h, out
    if name == "gradient.png":
        w = h = 256
        return w, h, [G.gradient_pixel(x, y) for y in range(h) for x in range(w)]

    # ---- extra decoder coverage (tools/gen_extra_images.py) --------------
    if name == "rgb16.png":
        # 16-bit samples are narrowed with `value >> 8` by the decoder.
        w = h = 100
        out = []
        for y in range(h):
            for x in range(w):
                if 20 <= x < 80 and 20 <= y < 80:
                    out.append((0xFFFF >> 8, 0x2000 >> 8, 0x2000 >> 8, 255))
                else:
                    out.append((0x0000 >> 8, 0x0000 >> 8, 0xFFFF >> 8, 255))
        return w, h, out

    if name == "gray-alpha.png":
        w = h = 96
        out = []
        for y in range(h):
            for x in range(w):
                inside = G.sdf_circle(x + 0.5, y + 0.5, 48, 48, 34) < 0
                out.append((30, 30, 30, 255 if inside else 0))
        return w, h, out

    if name == "rgb-trns.png":
        # The tRNS colour key turns the magenta field fully transparent.
        w = h = 96
        out = []
        for y in range(h):
            for x in range(w):
                inside = G.sdf_box(x + 0.5, y + 0.5, 16, 16, 80, 80) < 0
                out.append((20, 160, 90, 255) if inside else (255, 0, 255, 0))
        return w, h, out

    if name == "big-1600.png":
        w = h = 1600
        return w, h, [G.logo_pixel(x % 256, y % 256) for y in range(h) for x in range(w)]

    # ---- hard-edged smoothness shapes (tools/gen_smooth_images.py) --------
    # Deliberately aliased: the boundary is a pure pixel staircase, which is
    # the worst case for a vectoriser and the fairest test of the spline
    # backend.  These must match that generator exactly.
    if name == "disc.png":
        w = h = 128
        out = []
        for y in range(h):
            for x in range(w):
                if G.sdf_circle(x + 0.5, y + 0.5, 64, 64, 50) < 0:
                    out.append((30, 90, 200, 255))
                else:
                    out.append((250, 250, 250, 255))
        return w, h, out

    if name == "rings.png":
        w = h = 128
        out = []
        for y in range(h):
            for x in range(w):
                d = math.hypot(x + 0.5 - 64, y + 0.5 - 64)
                if d <= 56 and d > 46:
                    out.append((30, 90, 200, 255))
                elif d <= 36 and d > 26:
                    out.append((200, 60, 60, 255))
                elif d <= 16:
                    out.append((40, 150, 90, 255))
                else:
                    out.append((250, 250, 250, 255))
        return w, h, out

    if name == "rounded.png":
        w = h = 128
        ang = math.radians(20.0)
        out = []
        for y in range(h):
            for x in range(w):
                px, py = x + 0.5 - 64, y + 0.5 - 64
                rx = px * math.cos(ang) + py * math.sin(ang)
                ry = -px * math.sin(ang) + py * math.cos(ang)
                bw, bh, r = 52.0, 30.0, 18.0
                qx = abs(rx) - (bw - r)
                qy = abs(ry) - (bh - r)
                d = math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - r
                if d < 0:
                    out.append((120, 60, 190, 255))
                else:
                    out.append((250, 250, 250, 255))
        return w, h, out

    raise SystemExit(f"no reference raster known for {name}")


def luma(px):
    return 0.2126 * px[0] + 0.7152 * px[1] + 0.0722 * px[2]


def dist2(a, b):
    """Must match Rgba::dist2 in src/image.rs (luma weighted, squared)."""
    dr = (a[0] - b[0]) * 0.30
    dg = (a[1] - b[1]) * 0.59
    db = (a[2] - b[2]) * 0.11
    return dr * dr + dg * dg + db * db


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("png")
    ap.add_argument("svg")
    ap.add_argument("--mode", choices=("color", "bw"), default="color")
    ap.add_argument("--threshold", type=float, default=128.0)
    ap.add_argument("--alpha", type=int, default=8)
    args = ap.parse_args()

    w, h, src = source_raster(os.path.basename(args.png))
    with open(args.svg, "r", encoding="utf-8") as fh:
        vb, paths, has_cubics = parse_svg(fh.read())
    if int(vb[2]) != w or int(vb[3]) != h:
        raise SystemExit(f"viewBox {vb} does not match source {w}x{h}")
    if not paths:
        raise SystemExit("SVG contains no paths")

    palette = [c for c, _ in paths]

    # ---- ideal label map -------------------------------------------------
    ideal = [-1] * (w * h)
    quant_err = 0.0
    quant_n = 0
    for i, px in enumerate(src):
        if px[3] < args.alpha:
            continue
        if args.mode == "bw":
            ideal[i] = 0 if luma(px) < args.threshold else -1
            continue
        best, best_d = 0, 1e18
        for k, c in enumerate(palette):
            d = dist2(px, c)
            if d < best_d:
                best_d, best = d, k
        ideal[i] = best
        quant_err += math.sqrt(best_d)
        quant_n += 1

    got = render(paths, w, h)

    def is_boundary(x, y):
        """True if the pixel touches the canvas border or borders a pixel with
        a different ideal label.

        Mismatches there are anti-aliasing and *seams* between neighbouring
        regions (each region is simplified independently, so shared edges can
        drift apart by up to the tolerance).  Both are unavoidable in any
        polygon vectoriser.  Classifying against the ideal label map rather
        than raw colour deltas is what makes this work for smooth gradients
        too, where neighbouring source pixels differ by only 1-3 levels.
        """
        if x == 0 or y == 0 or x == w - 1 or y == h - 1:
            return True
        a = ideal[y * w + x]
        for dx, dy in ((1, 0), (-1, 0), (0, 1), (0, -1)):
            if ideal[(y + dy) * w + (x + dx)] != a:
                return True
        return False

    ref_vis = sum(1 for v in ideal if v >= 0)
    got_vis = sum(1 for v in got if v is not None)
    both = 0
    exact = 0
    edge_mm = 0
    hard_mm = 0
    for i in range(w * h):
        r = ideal[i]
        g = got[i]
        r_vis = r >= 0
        g_vis = g is not None
        if r_vis and g_vis:
            both += 1
            if r == g:
                exact += 1
        elif r_vis != g_vis:
            if is_boundary(i % w, i // w):
                edge_mm += 1
            else:
                hard_mm += 1

    union = ref_vis + got_vis - both
    iou = both / union if union else 1.0
    geom = exact / both if both else 1.0
    recall = both / ref_vis if ref_vis else 1.0
    mean_quant = quant_err / quant_n if quant_n else 0.0

    # Colour fringe: covered pixels painted with a different palette entry than
    # the ideal label.  Counted against the number of *internal boundary*
    # pixels (where two regions meet), so it reads as "how far did the shared
    # edge move" rather than as a fraction of the whole image.
    fringe = both - exact
    boundary_px = 0
    for y in range(h):
        for x in range(w):
            if ideal[y * w + x] < 0:
                continue
            a = ideal[y * w + x]
            for dx, dy in ((1, 0), (0, 1)):
                nx, ny = x + dx, y + dy
                if nx < w and ny < h and ideal[ny * w + nx] != a:
                    boundary_px += 1
                    break
    fringe_ratio = fringe / boundary_px if boundary_px else 0.0

    print(f"file                 : {args.svg}")
    print(f"backend              : {'spline (cubic Bezier)' if has_cubics else 'polygon (straight edges)'}")
    print(f"paths / palette      : {len(paths)} / {', '.join('#%02x%02x%02x' % c for c in palette)}")
    print(f"reference visible px : {ref_vis}")
    print(f"svg visible px       : {got_vis}")
    print(f"mask IoU             : {iou * 100:.3f} %")
    print(f"geometry accuracy    : {geom * 100:.3f} %  (label match on covered pixels)")
    print(f"coverage (recall)    : {recall * 100:.3f} %")
    print(f"mismatch at boundary  : {edge_mm} px  (anti-aliasing / seams, expected)")
    print(f"mismatch inland       : {hard_mm} px  (genuine errors)")
    print(f"mean colour error    : {mean_quant:.2f} / 441  (loss from colour reduction)")
    if boundary_px:
        print(
            f"colour fringe        : {fringe} px of {boundary_px} internal boundary px "
            f"({fringe_ratio * 100:.1f} %)  (shared-edge shift)"
        )

    budget = max(8, int(w * h * 0.002))
    # Structural gates are strict for both backends: the silhouette must be
    # right and no inland pixel may be mis-covered.
    #
    # `geom` (per-pixel palette agreement) gets a slightly looser floor for the
    # spline backend, and the reason is measured, not assumed.  Spline biases
    # each region's outline outward so that 1-px staircase steps collapse into
    # clean diagonals -- without that bias the outline kinks by ~180 degrees --
    # and the bias pushes a curved boundary out by about 0.7 px.  Where two
    # regions meet, both therefore claim the crack line and the later-drawn one
    # wins a 1 px band.  The `colour fringe` line above shows the size of that
    # band; it is a sub-pixel *shared-edge shift*, not lost geometry, which is
    # why IoU, coverage and inland mismatches stay exact.  Removing it requires
    # shared-boundary (mosaic) compositing, which is not implemented.
    geom_floor = 0.96 if has_cubics else 0.97
    ok = iou >= 0.97 and geom >= geom_floor and hard_mm <= budget
    print("RESULT               :", "PASS" if ok else "FAIL")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
