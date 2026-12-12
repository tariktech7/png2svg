"""Build a test image with strong uneven illumination.

Left edge is near-white, right edge is mid-grey, and a solid black ring sits in
the middle.  A global threshold either loses the left half of the ring (too
high) or floods the right half of the background (too low).  An adaptive
threshold must recover the ring on both sides.
"""
from PIL import Image, ImageDraw

W = H = 320
img = Image.new("L", (W, H))
px = img.load()
for x in range(W):
    v = int(round(250 - (x / (W - 1)) * 150))  # 250 .. 100
    for y in range(H):
        px[x, y] = v

d = ImageDraw.Draw(img)
d.ellipse([90, 90, 230, 230], outline=20, width=14)

img.convert("RGB").save("testdata/uneven.png")
print("wrote testdata/uneven.png", img.size)
