# MCP server — the AI interface

`mcp/server.js` is a Model Context Protocol server over stdio. It turns "make me
an SVG of this image" into one good result, so an assistant does not have to
understand palettes, splines or staircase artefacts.

Zero dependencies: plain Node, and it shells out to `png2svg.exe`.

```
node mcp/server.js
```

The binary is found via `PNG2SVG_BIN`, then `png2svg.exe` next to the server,
then `target/release/png2svg.exe`, then `PATH`. Only PNG and JPEG come in —
convert WebP or GIF first.

## Client setup

Any MCP client works. For Claude Desktop, `claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "png2svg": {
      "command": "node",
      "args": ["C:/path/to/png2svg/mcp/server.js"]
    }
  }
}
```

## The manual the agent gets

On `initialize` the server sends `INSTRUCTIONS`. It is the short version of the
rules below: start with `vectorize`; for a badge use `badge: true` plus the real
palette; never return SVG text, return the path; check `crossings` and
`meanKink` in the summary; two calls are enough for one picture.

## Tools

| Tool | What it does |
|---|---|
| `vectorize` | The default. Inspects the image, picks palette size, denoise and trace resolution, converts, measures the result, retries once if the geometry is defective. Returns a short summary and the output path. |
| `inspect_image` | Reports size, format, colour count, style, transparency, saturation, edge density and suggested settings, without converting. |
| `refine` | Converts again with a few fields changed and keeps the rest (e.g. `colours: 8` after the user says "fewer colours"). |
| `make_stl` | Converts straight into a printable file: one object, a body of `thicknessMm`, and every colour area raised 0.02 mm more than the one before, so each area keeps its own surface and colour in the slicer. `back: "mirror"` repeats the picture so it reads correctly from behind, `through` passes it through, `flat` (default) leaves one colour on the back. `format: "3mf"` writes a 3MF instead of an STL: the same solid, but with one part per colour and the colour written down, so the slicer colours the areas by itself. With `removeBackground: true` the base follows the remaining outline, so the piece prints as the logo, not as the full canvas. |

Without a palette a badge keeps **six** colours: a crest has a handful of flat
colours, and every extra one only turns the anti-aliasing of an edge or the
shading of a shield into another area.

Main arguments of `vectorize` and `refine`: `path`, `output`, `colours`,
`denoise`, `upscale`, `minArea`, `despeckle`, `clean`, `preset`, `fit`,
`detail`, `badge`, `palette`, `removeBackground`, `corner`, `splice`,
`fitError`, `length`, `notes` (the user's own words; keywords are mapped to
settings). `make_stl` takes the same list except `colours`, `clean`, `preset`,
`detail` and `notes`, plus `widthMm`, `heightMm`, `thicknessMm`, `back` and
`format`, so a print can use exactly the curve settings tuned on the picture.

## Recipe for a 3D print

```
make_stl { path: "logo.png", widthMm: 80, thicknessMm: 3, badge: true, back: "mirror" }
make_stl { path: "logo.png", widthMm: 80, format: "3mf" }
```

One call, one file. `widthMm` alone keeps the picture in proportion and the
height follows; give `widthMm` and `heightMm` together only when the user
really wants the model stretched. The answer is three lines:

```
ok C:/work/logo.stl
size 80 x 80 x 3.16 mm · 5748 triangles · 281 KB
print: one object · mirror back · body 3 mm · every colour area raised 0.02 mm, so each one is its own surface
```

The height in the answer is the body plus the relief, so a 3 mm body with six
colour areas measures a little over 3 mm. Palette and trace settings come from
the same autopilot as `vectorize`, so a logo wants `badge: true` or a real
`palette`. The CLI path is `png2svg convert logo.png --stl --width-mm 80
--thickness-mm 3 --back mirror -o logo.stl`.

## Recipe for a crest, badge or logo

```
vectorize { path, badge: true, palette: ["#1b181c", "#ffffff", "#e3001b"] }
```

That traces at 4x, absorbs islands up to 20 px, drops shapes under 30 px,
removes every area that touches the image edge (the white inside the subject
stays, and so does a frame or outline — it only surrounds the picture), and fits
curves with corner 45 / splice 45 / fit error 6 / length 4. Read the palette off
the picture; two to five entries is normal.

Measured on the 1200x1200 SV VESTIA shield (three colours, 17 letters and
digits, a webp with 19 487 distinct shades): 3 colours, 57 closed outlines,
192 KB, 3.8 s, `crossings` 0, `meanKink` 0.6°, and 0.18 % of the pixels differ
from the source — a one-pixel band along the edges and nothing else. Tracing at
2x left 0.36 %, and a tighter fit at 4x put 4 self-crossings in, which is why
the error stays at 6.

Measured on 20 Premier League and 18 Bundesliga crests: 1.7 % to 9.6 % of the
pixels differ (a 500 px source scores worse than a 1200 px one, because its
edge band is a larger share of the picture), 31 to 647 closed outlines, and 0 to
6 self-crossings. The 500 px crests are the hard case: their letters are only a
few pixels wide, and the recipe still keeps them closed.

## Recipe for a normal photo or a busy illustration

```
vectorize { path }
```

Leave `badge` off. A photo gets 16 colours, denoise 1.4, a trace at up to 2x,
shapes under 30 px² dropped, colour islands up to 48 px merged into their
neighbours, and curves fitted with corner 55 / splice 45 / fit error 4 /
length 3. The result is a clean, poster-like drawing of the picture, not a
photo copy: a photo has thousands of shades, and a palette big enough to follow
them turns every bit of sensor noise into its own island.

Measured on 16 real photos (cosplay, a convention hall, a cat on a meadow,
street food, Lego, model figures). A 1280x1700 street photo:

| settings | rings | self-crossings | file |
|---|---|---|---|
| 48 colours, denoise 0, same cleanup | 9 153 | 196 | 5.3 MB |
| **16 colours, denoise 1.4** | **4 981** | **60** | **3.9 MB** |

A 1280x1281 cat photo: 3 542 rings / 493 crossings / 5.3 MB became 1 200 rings /
25 crossings / 2.5 MB. A museum figure on a plain background kept 1.4 % of the
pixels off, a busy street scene 30 % — a 16-colour poster cannot match a photo
pixel for pixel, and it is not meant to.

Ask for `detail: "high"` or a bigger `colours` when the user wants more of the
picture, and `detail: "low"` or fewer `colours` for a flatter look. Flat art
(anime line art, a screenshot, a sticker) is recognised as `flat` or `graphic`
and keeps its own handful of colours without the blur.

## Reading the summary

- `crossings` should be 0. If not, `refine` with a little more `denoise`.
- `meanKink` under about 10° means smooth curves.
- `paths` in the tens or low hundreds is normal for a badge. A photo has a few
  thousand; tens of thousands means the palette is too big or the picture too
  detailed.
- `denoise` above 4 softens corners. Do not go past it.
- Do not set `minArea` or `despeckle` to 0 for a file you hand over.

## Tests

```
node mcp/test.js            # 51 checks, spawns the real server
node mcp/test.js image.png  # same, on your own picture
```
