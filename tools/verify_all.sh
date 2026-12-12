#!/usr/bin/env bash
# Rebuilds the test images, converts them with png2svg and verifies every
# output pixel by pixel.  Run from the project root.
set -u

PY="${PY:-python}"
BIN="${BIN:-./target/release/png2svg.exe}"
[ -x "$BIN" ] || BIN="./target/release/png2svg"

echo "=== building ==="
# Always rebuild: a stale binary silently verifies the *previous* code, which
# is the most expensive kind of false PASS.
cargo build --release || exit 1

echo
echo "=== generating test images ==="
"$PY" tools/gen_test_images.py || exit 1
"$PY" tools/gen_extra_images.py || exit 1
"$PY" tools/gen_smooth_images.py || exit 1

echo
echo "=== converting ==="
"$BIN" testdata/logo.png            --colors 8                  -o out/logo.svg
"$BIN" testdata/logo-interlaced.png --colors 8                  -o out/logo-interlaced.svg
"$BIN" testdata/icon-gray.png       --mode bw --threshold 128   -o out/icon.svg
"$BIN" testdata/palette4.png        --colors 8                  -o out/palette.svg
"$BIN" testdata/gradient.png        --colors 12                 -o out/gradient.svg
"$BIN" testdata/extra/rgb16.png        --colors 4   -o out/rgb16.svg
"$BIN" testdata/extra/gray-alpha.png   --colors 4   -o out/gray-alpha.svg
"$BIN" testdata/extra/rgb-trns.png     --colors 4   -o out/rgb-trns.svg
"$BIN" testdata/extra/big-1600.png     --colors 8   -o out/big.svg
# Hard-edged smoothness shapes, both backends, so a spline regression cannot
# hide behind the polygon baseline.
"$BIN" testdata/smooth/disc.png    --colors 8 --fit spline  -o out/disc-spline.svg
"$BIN" testdata/smooth/rings.png   --colors 8 --fit spline  -o out/rings-spline.svg
"$BIN" testdata/smooth/rounded.png --colors 8 --fit spline  -o out/rounded-spline.svg
"$BIN" testdata/smooth/disc.png    --colors 8 --fit polygon -o out/disc-polygon.svg
"$BIN" testdata/smooth/rings.png   --colors 8 --fit polygon -o out/rings-polygon.svg
"$BIN" testdata/smooth/rounded.png --colors 8 --fit polygon -o out/rounded-polygon.svg

fail=0
run() {
  echo
  echo "=== verify: $* ==="
  "$PY" tools/verify_svg.py "$@" || fail=1
}

run testdata/logo.png            out/logo.svg
run testdata/logo-interlaced.png out/logo-interlaced.svg
run testdata/icon-gray.png       out/icon.svg --mode bw --threshold 128
run testdata/palette4.png        out/palette.svg
run testdata/gradient.png        out/gradient.svg
run testdata/extra/rgb16.png     out/rgb16.svg
run testdata/extra/gray-alpha.png out/gray-alpha.svg
run testdata/extra/rgb-trns.png  out/rgb-trns.svg
run testdata/extra/big-1600.png  out/big.svg
run testdata/smooth/disc.png     out/disc-spline.svg
run testdata/smooth/rings.png    out/rings-spline.svg
run testdata/smooth/rounded.png  out/rounded-spline.svg
run testdata/smooth/disc.png     out/disc-polygon.svg
run testdata/smooth/rings.png    out/rings-polygon.svg
run testdata/smooth/rounded.png  out/rounded-polygon.svg

echo
if [ "$fail" -eq 0 ]; then
  echo "ALL VERIFICATIONS PASSED"
else
  echo "SOME VERIFICATIONS FAILED"
fi
exit "$fail"
