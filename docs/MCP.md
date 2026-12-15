# MCP server — the AI interface

`mcp/server.js` is a Model Context Protocol server over stdio. It turns "make me
an SVG of this image" into one good result, so an assistant does not have to
understand palettes, splines or staircase artefacts.

Zero dependencies: plain Node (18 or newer), and it shells out to `png2svg.exe`
1.13.0 or newer. An older converter is refused with a clear message.

```
node mcp/server.js
```

The binary is found via `PNG2SVG_BIN`; without it the newest of `png2svg.exe` in
the project folder and `target/release/png2svg.exe`, then the installed copy in
`%LOCALAPPDATA%\Programs\png2svg`, then `PATH`. PNG, JPEG and BMP come in —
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

Claude Code:

```
claude mcp add png2svg -- node C:/path/to/png2svg/mcp/server.js
```

## Tools

| Tool | What it does |
|---|---|
| `vectorize` | The default, with the path only. Looks at the picture, picks the settings (`--auto`), converts, and retries once if the geometry is defective. |
| `refine` | Converts the same picture again and keeps everything of the last call for it, the output path included. Pass only what should change; `null` puts a field back to automatic. |
| `vectorize_folder` | A whole folder in one run, each picture with its own settings. Skips what has an SVG already, unless `overwrite` is set. `pattern`, `recursive`, `outputDir`. |
| `inspect_image` | Size, colour count, kind and the settings `vectorize` would pick. Writes nothing. |
| `make_stl` | Straight to a printable file: one object, a body of `thicknessMm`, every colour area raised 0.02 mm more than the one before. `format: "3mf"` writes one part per colour with the colour written down, so the slicer colours the areas by itself. `back` is `flat`, `mirror` or `through`. With `removeBackground: true` the base follows the remaining outline. |

## What comes back

```
ok C:/work/logo.svg
256x256 · 4 colours · 5 paths · 2 KB · 93 ms · auto: flat artwork
quality: meanKink 1.6° · crossings 0 · off 4.3%
settings: colours=4 denoise=0 upscale=1 minArea=6 despeckle=6 fit=spline
```

- **A picture**: the original on the left, the result on the right, as a small
  PNG. The assistant sees whether a colour is missing instead of guessing it from
  numbers. `preview: false` leaves it out.
- **`structuredContent`**: the same facts as data, with the settings really used.
- **Never the SVG text.** A 600 KB path string costs six figures of tokens.

How to read the numbers:

- `off` is the share of pixels clearly different from the original. For flat art
  that is the edges, a few percent; a photo in 24 colours is higher.
- `crossings` should be 0 or close to it. If not, `refine` with more `denoise`.
- `meanKink` under about 10° means smooth curves.
- `paths` in the tens or hundreds is normal. Tens of thousands means the palette
  is too big or the picture too detailed.

## Arguments

All converting tools share one list: `notes` (the user's own words; keywords are
mapped to settings), `colours`, `palette`, `removeBackground`, `detail`, `clean`,
`badge`, `preset`, `denoise`, `upscale`, `minArea`, `despeckle`, `fit`, `corner`,
`splice`, `fitError`, `length`, `preview`. `vectorize_folder` takes the subset
that makes sense for many pictures. Whatever is set by hand wins over the
automatic choice, the preset and the badge recipe.

A misspelt argument or a value out of range is an error that names the allowed
ones. It is never ignored without a word.

## Recipes

**A crest, badge or soft-edged logo on a plain field**

```
vectorize { path, badge: true, palette: ["#1b181c", "#ffffff", "#e3001b"] }
```

Traces at 4x, absorbs islands up to 20 px, drops shapes under 30 px², removes
every area that touches the image edge (the white inside the subject stays), and
fits curves with corner 45 / splice 45 / fit error 6 / length 4. Read the palette
off the picture; two to five entries is normal. Without a palette it keeps six
colours, or as many as `colours` says.

Measured on a 1200x1200 shield (three colours, 17 letters and digits): 57 closed
outlines, 192 KB, `crossings` 0, and 0.18 % of the pixels differ — a one-pixel
band along the edges. Tracing at 2x left 0.36 %, and a tighter fit at 4x put 4
self-crossings in, which is why the error stays at 6.

**A photo or a busy illustration**

```
vectorize { path }
```

24 colours and a blur that grows with the picture. The result is a clean,
poster-like drawing, not a photo copy. `detail: "high"` for more of the picture,
`detail: "low"` for a flatter look.

**A 3D print**

```
make_stl { path: "logo.png", widthMm: 80, thicknessMm: 3, badge: true, back: "mirror" }
make_stl { path: "logo.png", widthMm: 80, format: "3mf" }
```

`widthMm` alone keeps the picture in proportion; give `heightMm` too only to
stretch it. The height in the answer is the body plus the relief.

## Protocol

Speaks 2025-06-18, 2025-03-26 and 2024-11-05 and answers with the version the
client asked for. A cancelled request stops the converter. A client that sends a
`progressToken` hears every two seconds that the work goes on.

## Tests

```
node mcp/test.js            # 73 checks, spawns the real server
node mcp/test.js image.png  # same, on your own picture
```
