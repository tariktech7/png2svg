# Command line

`png2svg` without arguments opens the editor. With a picture and any option, or
with the word `convert`, it converts and exits. `png2svg -h` shows the short
help, `png2svg --help` every option.

```powershell
png2svg convert logo.png                        # logo.svg next to the picture
png2svg convert photo.jpg -o photo.svg
png2svg convert *.png --out-dir svg             # many pictures
png2svg convert pictures -r --out-dir svg --skip-existing
png2svg convert - < logo.png > logo.svg         # standard input and output
```

The result, preview and comparison need separate destinations. A destination
that points to an input file is rejected before conversion starts. Only one
result can use standard output, which requires file destinations for
`--json` and `--report`.

## Settings

Every picture gets the settings that suit it. Flat artwork keeps exactly the
colours it has and its sharp corners; a photo gets enough colours, and smooth
gradients where it has smooth ramps. The line after the result says what was
picked:

```text
logo.png -> logo.svg  [512x512, 4 colours, 31 paths, ...]  auto: flat artwork, 4 colours
```

Every option you set by hand wins over the automatic choice:

```powershell
png2svg convert logo.png --colors 6             # automatic, but six colours
png2svg convert logo.png --no-auto              # the fixed defaults instead
png2svg convert logo.png --preset logo          # a named bundle instead
```

| Preset    | For                                                     |
| --------- | ------------------------------------------------------- |
| `logo`    | sharp corners, small palette                            |
| `icon`    | tiny palette, strong noise filter                       |
| `photo`   | 64 colours, gradients, highest fidelity                 |
| `scan`    | one ink colour, straight edges                          |
| `lineart` | one ink colour, smooth strokes, transparent background  |

The options used most:

| Option                     | What it does                                             |
| -------------------------- | -------------------------------------------------------- |
| `--colors <N>`             | palette size, 2 to 256                                   |
| `--palette '#112233,#fff'` | exactly these colours, for brand colours                 |
| `--remove-background`      | everything that touches the edge becomes transparent     |
| `--fit-error <PX>`         | how closely curves follow the picture (smaller = closer) |
| `--despeckle <N>`          | swallow colour islands of up to N pixels                 |
| `--gradients`              | fill smooth ramps with gradients instead of flat bands   |
| `--mode bw`                | one ink colour, for scans and line art                   |
| `--compare <FILE>`         | a PNG with original and result side by side              |

## Project file

A `png2svg.toml` in the working folder (or `--config <FILE>`) holds settings for
a whole project. Keys are the long options without the dashes:

```toml
colors = 8
remove_background = true
despeckle = 12

[output]
background = "none"
precision = 2
```

Precedence, weakest first: built-in default, `--preset`, the project file, the
command line. `png2svg --print-config` shows every resolved value and where it
came from.

## 3D printing

```powershell
png2svg convert badge.png --3mf --width-mm 80               # one part per colour
png2svg convert logo.png --stl --width-mm 80 --thickness-mm 3
png2svg convert logo.png --target 3d --width-mm 60 -o logo-3d.svg
```

The 3MF carries one part per colour with its colour written down, so a slicer
such as Bambu Studio or PrusaSlicer colours the areas by itself. `--back mirror`
prints the picture on the back as well. `--target 3d` writes an SVG in
millimetres with nonzero winding, the form Blender and slicers expect. Areas
narrower than the nozzle (`--nozzle`, default 0.4 mm) are reported.

## For scripts

| Option           | What it does                                                       |
| ---------------- | ------------------------------------------------------------------ |
| `--json`         | one JSON object per picture: size, colours, paths, and how far the result is from the picture (`meanError`, `offShare`) |
| `--stats`        | describe the picture and suggest settings, convert nothing         |
| `--check`        | convert in memory and check the geometry, write nothing            |
| `--dry-run`      | list what would be converted with which settings                   |
| `-j, --jobs <N>` | pictures converted at the same time                                |
| `-q, --quiet`    | no output per picture                                              |

Exit codes: `0` everything converted, `1` at least one picture failed, `2` a
wrong option or, with `--check`, a quality violation.

Tab completion: `png2svg completions powershell | Out-String | Invoke-Expression`
(or `bash`).
