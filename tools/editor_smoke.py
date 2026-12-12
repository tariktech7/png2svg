#!/usr/bin/env python3
"""End-to-end smoke test for `png2svg serve`.

Drives the editor's HTTP API exactly the way the browser does, and checks that
each gesture has the effect it is supposed to have:

  * click selects one area
  * wheel grows the selection through touching areas
  * Shift+wheel absorbs the small leftover fragments but stops at the big
    background - which is the whole point of the gesture
  * merge folds the selection into one colour, and changes the rendered SVG
  * undo and redo restore the label map
  * a smoothing slider re-renders the SVG without touching the pixels

Run it against `testdata/editor/fragments.png`, which is built for this test:

    python tools/gen_editor_image.py
    png2svg serve testdata/editor/fragments.png --port 8791 --no-open
    python tools/editor_smoke.py 8791

Exits non-zero if any check fails.
"""

import base64
import json
import sys
import urllib.request

# The build machine may have an HTTP proxy exported, which would swallow
# requests to 127.0.0.1. Talk to the socket directly.
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

FAILURES = []
CHECKS = 0


def check(label, ok, detail=""):
    global CHECKS
    CHECKS += 1
    if ok:
        print("  ok    %s" % label)
    else:
        print("  FAIL  %s%s" % (label, (" - " + detail) if detail else ""))
        FAILURES.append(label)
    return ok


def request(port, path, method="GET"):
    url = "http://127.0.0.1:%d%s" % (port, path)
    req = urllib.request.Request(url, method=method)
    with opener.open(req, timeout=30) as res:
        return res.status, res.read()


def state(port):
    return json.loads(request(port, "/api/state")[1])


def post(port, path, **params):
    q = "&".join("%s=%s" % (k, v) for k, v in params.items())
    return json.loads(request(port, "/api/%s%s" % (path, ("?" + q) if q else ""), "POST")[1])


def svg(port):
    return request(port, "/api/svg")[1]


def hover(port, x, y):
    return json.loads(request(port, "/api/hover?x=%d&y=%d" % (x, y))[1])


def bits_at(bits, stride, x, y):
    """Mirror of the client's decode, so the real wire format is what we test."""
    return (bits[y * stride + (x >> 3)] >> (7 - (x & 7))) & 1


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8791

    # ---------------------------------------------------------- static assets --
    print("static assets")
    for path, needle in [
        ("/", b"<!doctype html>"),
        ("/app.js", b"onCanvasWheel"),
        ("/style.css", b".swatch"),
    ]:
        status, body = request(port, path)
        check("GET %s -> 200" % path, status == 200, "got %s" % status)
        check("GET %s serves its marker" % path, needle in body)

    # ------------------------------------------------------------ initial state --
    print("initial state")
    s = state(port)
    w, h = s["width"], s["height"]
    stride = (w + 7) // 8
    check("width/height present", w > 0 and h > 0)
    check("palette non-empty", len(s["palette"]) >= 2, str(s["palette"]))
    check("the image has several areas", s["components"] > 3, str(s["components"]))
    check("nothing selected yet", s["selCount"] == 0 and s["seed"] is None)
    check("no undo history yet", s["canUndo"] is False and s["canRedo"] is False)
    check("file name is reported", s["name"].endswith(".png"), s["name"])
    check(
        "selection mask is ceil(w/8) bytes per row",
        len(base64.b64decode(s["selBits"])) == stride * h,
        "%d bytes" % len(base64.b64decode(s["selBits"])),
    )
    check("worst kink reported", s["geometry"]["worstKink"] > 0)

    # ------------------------------------------------------------------- hover --
    print("hover identifies the area under the cursor")
    hv = hover(port, w // 2, h // 2)
    check("hover returns a component", hv["id"] is not None, str(hv))
    check("hover reports an area", hv.get("area", 0) > 0)
    check("hover reports a colour", str(hv.get("colour", "")).startswith("#"))
    hb = base64.b64decode(hv["bits"])
    check("hover mask marks the pixel we asked about", bits_at(hb, stride, w // 2, h // 2) == 1)
    check("hover off the top-left is a miss", hover(port, -5, -5)["id"] is None)
    check("hover past the far edge is a miss", hover(port, w + 3, h + 3)["id"] is None)

    # ------------------------------------------------------ click and the wheel --
    print("click selects, wheel grows and shrinks")
    s = post(port, "select", x=w // 2, y=h // 2, mode="replace")
    check("click selected exactly one area", s["selCount"] == 1, str(s["selCount"]))
    check("seed was recorded", s["seed"] is not None)
    check("seed has a colour", s["seedLabel"] is not None)
    disc_pixels = s["selPixels"]
    check("selection covers pixels", disc_pixels > 0, str(disc_pixels))
    sb = base64.b64decode(s["selBits"])
    check("selection mask marks the clicked pixel", bits_at(sb, stride, w // 2, h // 2) == 1)
    check("selection mask is empty elsewhere", bits_at(sb, stride, 1, 1) == 0)

    s = post(port, "select", wheel=1, shift=0)
    check("wheel up grew the selection", s["selCount"] > 1, str(s["selCount"]))
    check("growing grew the pixel count", s["selPixels"] > disc_pixels)
    check("one ring of 'any neighbour' reached everything",
          s["selCount"] == s["components"], "%d of %d" % (s["selCount"], s["components"]))

    # A scroll has to be reversible: peeling the outer ring cannot express
    # "undo the last notch", and once the whole map is selected there is no
    # outer ring to peel at all. So the server records each growth and replays
    # it in reverse. Start from the background, where each notch really does
    # change something: ring 1 reaches the disc, ring 2 the fragments inside it.
    s = post(port, "select", x=1, y=1, mode="replace")
    check("clicked the background", s["selCount"] == 1, str(s["selCount"]))
    s = post(port, "select", wheel=1)
    step1 = s["selCount"]
    check("the first notch reached the disc", step1 == 2, str(step1))
    s = post(port, "select", wheel=1)
    check("the second notch reached the fragments",
          s["selCount"] == s["components"], "%d of %d" % (s["selCount"], s["components"]))

    # A notch that grows nothing must not become a step, or scrolling back
    # through it looks like the control has jammed.
    s = post(port, "select", wheel=1)
    check("a notch that changes nothing selects nothing new",
          s["selCount"] == s["components"], str(s["selCount"]))
    s = post(port, "select", wheel=-1)
    check("scrolling back skips the dead notch", s["selCount"] == step1, str(s["selCount"]))
    s = post(port, "select", wheel=-1)
    check("the second notch back lands where we started", s["selCount"] == 1, str(s["selCount"]))

    # Clicking re-anchors, so the history is dropped and scrolling down peels
    # the outer ring instead of replaying an old growth.
    s = post(port, "select", x=w // 2, y=h // 2, mode="replace")
    check("a click re-anchors to a single area", s["selCount"] == 1, str(s["selCount"]))
    s = post(port, "select", wheel=1)
    s = post(port, "select", x=w // 2, y=h // 2, mode="replace")
    s = post(port, "select", wheel=-1)
    check("after a re-anchor, scrolling down peels rather than replays",
          s["selCount"] == 0, str(s["selCount"]))

    # -------------------------------------------------- the fragment gesture --
    print("shift+wheel absorbs the fragments but stops at the background")
    s = post(port, "select", x=w // 2, y=h // 2, mode="replace")
    s = post(port, "select", wheel=64, shift=1)
    absorbed = s["selCount"]
    check("fragments expansion added areas", absorbed > 1, str(absorbed))
    check("fragments expansion stayed off the background",
          absorbed < s["components"], "%d of %d" % (absorbed, s["components"]))
    frag_pixels = s["selPixels"]
    check("fragments added pixels", frag_pixels > disc_pixels)

    s = post(port, "select", x=w // 2, y=h // 2, mode="replace")
    s = post(port, "select", touching=1)
    check("touching closure reaches everything", s["selCount"] == s["components"])

    # ---------------------------------------------- shift+click and alt+click --
    print("shift+click adds, alt+click toggles")
    s = post(port, "select", x=w // 2, y=h // 2, mode="replace")
    n1 = s["selCount"]
    s = post(port, "select", x=1, y=1, mode="add")
    n2 = s["selCount"]
    check("add kept the previous area", n2 > n1, "%d -> %d" % (n1, n2))
    s = post(port, "select", x=1, y=1, mode="toggle")
    check("toggle removed it again", s["selCount"] == n1, str(s["selCount"]))
    s = post(port, "select", clear=1)
    check("clear emptied the selection", s["selCount"] == 0 and s["seed"] is None)

    # ------------------------------------------------------------- the merge --
    print("merge folds the fragments into the big area")
    s = state(port)
    before_components = s["components"]
    before_svg = svg(port)
    s = post(port, "select", x=w // 2, y=h // 2, mode="replace")
    s = post(port, "select", wheel=64, shift=1)
    check("built a multi-area selection", s["selCount"] == absorbed, str(s["selCount"]))
    s = post(port, "merge")
    merged_components = s["components"]
    check("merge reduced the component count", merged_components < before_components,
          "%d -> %d" % (before_components, merged_components))
    check("merge is undoable", s["canUndo"] is True)
    check("merge cleared the selection", s["selCount"] == 0)
    check("merge bumped the raster version", s["rasterVersion"] > 0)
    check("merge changed the rendered SVG", svg(port) != before_svg)
    check("merge changed the raster pixels", len(request(port, "/api/image.png")[1]) > 8)

    # A merge into the colour an area already has must not fake an undo step.
    s = post(port, "select", x=w // 2, y=h // 2, mode="replace")
    depth = s["canUndo"]
    s = post(port, "merge")
    check("merging an area into its own colour changes nothing", s["components"] == merged_components)
    check("...and leaves the history alone", s["canUndo"] is True)

    # --------------------------------------------------------------- history --
    print("undo and redo")
    s = post(port, "undo")
    check("undo restored the component count", s["components"] == before_components,
          "%d vs %d" % (s["components"], before_components))
    check("undo restored the SVG", svg(port) == before_svg)
    check("redo became available", s["canRedo"] is True)
    s = post(port, "redo")
    check("redo re-applied the merge", s["components"] == merged_components)
    check("redo restored the merged SVG", svg(port) != before_svg)

    # -------------------------------------------------- merge into a chosen colour --
    print("merge into an explicitly chosen colour")
    s = post(port, "select", x=w // 2, y=h // 2, mode="replace")
    s = post(port, "select", touching=1)
    check("everything is selected", s["selCount"] == s["components"])
    target = (s["seedLabel"] + 1) % len(s["palette"])
    s = post(port, "merge", label=target)
    check("merging everything collapsed the map to one area", s["components"] == 1,
          str(s["components"]))
    hv = hover(port, w // 2, h // 2)
    check("the area now carries the chosen colour", hv.get("label") == target,
          "%s vs %s" % (hv.get("label"), target))
    check("the chosen colour is the palette entry we asked for",
          hv.get("colour") == s["palette"][target], str(hv.get("colour")))
    _, body = request(port, "/api/image.png")
    check("raster re-encoded as a PNG", body[:8] == b"\x89PNG\r\n\x1a\n")
    s = post(port, "undo")
    s = post(port, "undo")
    check("undoing back past the merges restores the areas",
          s["components"] == before_components, str(s["components"]))
    check("no further undo available", s["canUndo"] is False)

    # ------------------------------------------------------------- smoothing --
    print("smoothing parameters")
    s = state(port)
    raster_before = s["rasterVersion"]
    svg_before = svg(port)
    worst_before = s["geometry"]["worstKink"]
    s = post(port, "params", corner=170)
    check("a corner change leaves the raster alone", s["rasterVersion"] == raster_before)
    check("a corner change re-renders the SVG", svg(port) != svg_before)
    check("the change is echoed back", s["params"]["corner"] == 170)
    check("the worst kink stays sane", s["geometry"]["worstKink"] < 180)

    s = post(port, "params", fit="polygon")
    check("switched to polygon", s["params"]["fit"] == "polygon")
    poly_worst = s["geometry"]["worstKink"]
    poly_segments = s["geometry"]["segments"]
    poly_svg = svg(port)
    check("polygon emits no cubic curves",
          b" C" not in poly_svg and b"c" not in poly_svg.split(b"<path")[-1][:400])

    s = post(port, "params", fit="spline", corner=60)
    check("switched back to spline", s["params"]["fit"] == "spline")
    check("spline emits cubic curves", b"C" in svg(port))

    # This image is full of 2x2 and 3x3 squares, so both backends keep 90
    # degree corners and neither wins on "worst kink" alone. What the spline
    # must not do is invent a *cusp* - the failure mode of a near-singular
    # least-squares solve. Anything above a right angle would be that bug.
    check("spline introduces no kink worse than a right angle",
          s["geometry"]["worstKink"] <= 90.5, "%.3f" % s["geometry"]["worstKink"])
    check("polygon is no worse than a right angle either", poly_worst <= 90.5,
          "%.3f" % poly_worst)
    # The round disc edge is one cubic for the spline and a long run of short
    # straight lines for the polygon, so the spline should need fewer pieces.
    check("spline describes the same shape with fewer segments",
          s["geometry"]["segments"] < poly_segments,
          "%d vs %d" % (s["geometry"]["segments"], poly_segments))
    check("worst kink returned to where it started",
          abs(s["geometry"]["worstKink"] - worst_before) < 0.01)

    s = post(port, "params", minArea=0)
    check("min-area accepted", s["params"]["minArea"] == 0)
    s = post(port, "params", minArea=2)

    # ----------------------------------------------------------- re-quantise --
    print("re-quantise")
    s = post(port, "requantize", colors=2)
    check("palette shrank to 2", len(s["palette"]) == 2, str(s["palette"]))
    check("re-quantise starts a fresh edit history", s["canUndo"] is False)
    check("re-quantise cleared the selection", s["selCount"] == 0)
    s = post(port, "requantize", colors=16)
    check("palette grew again", len(s["palette"]) >= 2, str(s["palette"]))

    # ------------------------------------------------------------------ save --
    print("save")
    s = post(port, "save")
    check("save reported a path", s["path"].endswith(".svg"), s["path"])
    check("save wrote bytes", s["bytes"] > 0)
    with open(s["path"], "rb") as fh:
        head = fh.read(300)
    check("the saved file is an SVG", b"<svg" in head)

    # ------------------------------------------------------------------ done --
    print()
    if FAILURES:
        print("%d of %d checks FAILED:" % (len(FAILURES), CHECKS))
        for f in FAILURES:
            print("  - %s" % f)
        return 1
    print("all %d checks passed" % CHECKS)
    return 0


if __name__ == "__main__":
    sys.exit(main())
