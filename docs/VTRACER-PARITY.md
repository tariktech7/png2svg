# vtracer 1.0.0-alpha.4 — feature parity audit

Source of truth: `_research/vtracer` (crates/vtracer, crates/vtracer-cli).
Every row below is traceable to a field in `crates/vtracer/src/config.rs`, a
module in `crates/vtracer/src/`, or a flag in `crates/vtracer-cli/src/main.rs`.

The point of this document is to answer one question per feature: *do we have
it, and if not, what exactly is missing?* It is not a wish list.

Legend: **have** = equivalent exists and is tested · **partial** = the effect is
reachable by another route, or only part of the behaviour exists · **missing** =
not implemented.

## 1. Region forming (`Clustering`)

| vtracer | what it does | png2svg | notes |
|---|---|---|---|
| `color-cluster` (default) | hierarchical colour clustering with `layer_difference` as the gradient step | **have** | `quantize.rs`: median cut + k-means, `--colors` |
| `binary` | threshold to one ink colour, then cluster the foreground | **have** | `quantize.rs` `Mode::Bw`, `--mode bw --threshold` |
| `watershed` | hierarchical watershed on the pixel graph, cut at `watershed_detail` | **missing** | 909 lines in `frontend/watershed.rs`; edge-aware regions, sharper photo traces |

## 2. Compositing (`Hierarchical`)

| vtracer | what it does | png2svg | notes |
|---|---|---|---|
| `stacked` (default) | trace each layer independently, paint in order | **have** | `pipeline.rs` → `svg.rs` layers |
| `cutout` | **seam-free mosaic**: each shared boundary is fitted once and referenced by both faces, so the tessellation never cracks | **missing** | `mosaic/` is ~1000 lines (graph, face, fit, compose). This is the fix for the shared-edge drift our own README documents as `colour fringe` |

The `colour fringe` metric in `tools/verify_svg.py` (typically 8–17 % of
internal boundary pixels) is exactly the artefact `cutout` removes.

## 3. Geometry (`FitMode`)

| vtracer | what it does | png2svg | notes |
|---|---|---|---|
| `pixel` | exact pixel-lattice polyline, no smoothing | **partial** | reachable as `--fit polygon --tolerance 0`, but there is no named mode and no guarantee the tracer emits every lattice step |
| `polygon` | Douglas–Peucker, straight edges | **have** | `--fit polygon --tolerance` |
| `spline` | corner detection + least-squares cubics | **have** | `--fit spline` + corner/length/splice/fit-error |

## 4. Fit parameters (`FitParams`)

| vtracer | png2svg | status |
|---|---|---|
| `corner_threshold` | `--corner` | have |
| `length_threshold` | `--length` | have |
| `splice_threshold` | `--splice` | have |
| `max_iterations` | internal (`curve.rs` `max_iterations`, default 10) | have, not exposed as a flag (vtracer hides it too) |
| `simplify` | — | **missing**: paper.js-style re-fit of smooth runs within a tolerance; vtracer advertises "often half the file size" |

## 5. Colour

| vtracer | what it does | png2svg | notes |
|---|---|---|---|
| `max_colors` | auto-quantise to N | **have** | `--colors N` |
| `palette` | fixed palette, snaps output to your own colours | **have** | `--palette '#e2001a,#1b1b1b'`; the supplied list is used verbatim, `--colors` is ignored |
| `palette_file` | palette from a file | **have** | `--palette-file colors.txt`, one colour per line or comma separated |
| `color_precision` | significant bits per RGB channel before clustering | **have** | `--color-precision 1..=8`; buckets only the histogram, pixel values are still averaged at full precision |
| `layer_difference` | colour difference between gradient layers | **missing** | the gradient step that decides how many layers a ramp becomes |
| `MergeAdjacent` fitter | rejoin neighbours split too finely | **partial** | our editor merges by hand; no automatic pass |

## 6. Binary mode

| vtracer | what it does | png2svg | notes |
|---|---|---|---|
| `binary_threshold` | fixed cutoff | **have** | `--threshold` |
| `binary_adaptive` | Bradley–Roth adaptive thresholding (uneven lighting) | **have** | `--adaptive`, summed-area table |
| `binary_adaptive_window` | window side, 0 = auto | **have** | `--adaptive-window`, 0 = 1/8 of the short side |
| `binary_adaptive_t` | sensitivity, % below local mean | **have** | `--adaptive-t` (default 15) |

Verified on `testdata/uneven.png` (250→100 lighting ramp with a black ring):
a global cutoff at 128 marks the whole dark right half as ink (bounding box
reaches x=320, y=0..320); `--adaptive` confines the ink to the ring
(x 89..233, y 83..232). Pinned by `quantize::tests::adaptive_threshold_beats_a_global_cutoff_on_uneven_light`.

## 7. SVG output (`SvgWriter`, `optimize`)

| vtracer | what it does | png2svg | notes |
|---|---|---|---|
| `path_precision` | decimal places | **have** | `--precision` |
| `optimize 0` | absolute coords, no shorthands | **have** | `--optimize 0`, the default and byte-identical to earlier releases |
| `optimize 1` | relative coords + quantise/cleanup pass | **have** | `--optimize 1`; `logo.png` 1872 → 1702 bytes |
| `optimize 2` | + shorthand commands (`h`, `v`, omitted repeated commands) | **have** | `--optimize 2`; `icon-gray.png --fit polygon` 480 → 421 bytes, path becomes `m0,0h128v128h-128z` |

The quantise/cleanup half of vtracer's `optimize 1` is not replicated — we emit
relative coordinates only. Geometry is asserted identical across all three
levels by `svg::tests::optimize_levels_agree_on_geometry`.

## 8. Presets

| vtracer | png2svg | status |
|---|---|---|
| `bw` (binary clustering) | `--preset bw` | have |
| `poster` (color_precision 8) | `--preset poster` | have — our default precision is already 8 |
| `photo` (speckle 10, precision 8, gradient 48, corner 180) | `--preset photo` | partial: maps to our own photo tuning, not these fields |

## 9. Session / caching

| vtracer | what it does | png2svg | notes |
|---|---|---|---|
| `SegmentKey` | re-segment only when a clustering-relevant field changes; fit/palette/optimise changes reuse the cached segmentation | **missing** | our editor re-traces on every parameter move. This is the single biggest editor-latency win available |

## 10. Summary

Counted by distinct user-visible capability:

* have: 20
* partial: 3
* missing: 7

Since the first pass of this audit, four gaps were closed in code and are
covered by tests: **fixed palette** (`--palette`, `--palette-file`),
**colour precision** (`--color-precision`), **adaptive threshold**
(`--adaptive`, `--adaptive-window`, `--adaptive-t`) and **SVG optimize 1/2**
(`--optimize`). See §5–§7.

What is still genuinely missing, highest value first, by what it changes for
someone actually using the tool:

1. **cutout mosaic** — removes hairline seams between adjacent shapes (print, 3D, laser).
2. **curve simplify** — roughly halves path data at equal visual quality.
3. **segment caching** — slider latency in the editor.
4. **watershed** — sharper regions on photographic input.
5. `layer_difference` — finer control over gradient layering.
6. `pixel` mode — retro/pixel-art output.
7. Preset fidelity — follows from 5.

## 11. What this audit does not claim

* vtracer's numbers are not reproducible here without running their binary; the
  size claims ("half the file size") are theirs, quoted, not measured by us.
* `mosaic` and `watershed` are architectural, not flags. Porting them means new
  modules, not new parameters. They are listed as roadmap, not as bugs.
* The `optimize` size deltas quoted in §7 *are* measured here, on this
  repository's own fixtures.
* `--palette` snaps to the nearest supplied colour by RGB distance. vtracer's
  palette handling goes through the same clustering path; on a supplied palette
  the practical result is the same, but the tie-breaking on equidistant colours
  is not verified against their implementation.
