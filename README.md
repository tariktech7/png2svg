# png2svg

**From PNG, JPG or BMP to editable SVG, printable STL and multicolour 3MF.**

A native Windows editor and Rust CLI for logos, badges and line art. Edit curves and colours visually, or automate the same conversion from the command line. Image processing runs locally.

**[Windows releases](https://github.com/tariktech7/png2svg/releases)** · **[Build from source](#install)** · [CLI examples](#command-line) · [MCP guide](docs/MCP.md) · [MIT license](LICENSE)

![png2svg desktop editor with the image preview, tracing tools and settings](docs/screenshot.png)

| Editable SVG | 3D printing | Automation |
| --- | --- | --- |
| Bézier curves, fixed palettes and background removal | Printable STL and colour-separated 3MF for your slicer | CLI for batch conversion and a documented local MCP workflow |

## AI-assisted conversion via MCP

With the local MCP server configured in a compatible AI client, you can ask for the finished file instead of choosing conversion settings yourself:

> Convert this JPG into an editable SVG and remove the background.
>
> Turn this badge PNG into an 80 mm wide, multicolour 3MF for Bambu Studio.
>
> Make a printable STL from this logo with a 3 mm base.

The assistant gets a small picture back, original next to result, so it can judge the result itself.
See the [MCP workflow and tool reference](docs/MCP.md). The server is in [`mcp/`](mcp/server.js) in this repository and needs Node; the downloads do not include it.

<details>
<summary>Desktop editor reference</summary>

## The window

One row for the picture and the actions that end the job, one rail for the tools,
one column for the settings, one line of status at the bottom.

- **Top bar** — the menus, the file name with its size and colour count, the view
  switch (*Raster*, *Overlay*, *Vector* — *Vector* is what you see first), *Compare*, undo and redo, zoom and
  *Export SVG*. Same order every time; below 1180 px the wide parts fold into the
  menus instead of running together.
- **Tool rail** — select, circle colour, edge fix and remove, then background
  removal. The active tool is a filled square, and every tooltip names the tool
  and its key (`Select (V)`).
- **Properties panel** — collapsible sections in the order of the job: *Document*,
  *Presets*, *Selection*, *Palette*, *Vectorize*, *Output*, *Quality*. A section
  you close stays closed, also on the next start: the folded ones are kept in the
  same small file as the window size. Every parameter is one row: the name on
  the left, the exact value on the right, the slider under it. The edge between
  the picture and the column drags, a double click on that edge puts the width
  back to the start value, and the next start opens with the same width; at a
  narrow width the values stay whole, and only a long name is shortened with an
  ellipsis.
- **Status bar** — what just happened, the zoom, the time of the last render, and
  a reminder that nothing leaves the machine.
- **Start screen** — one card that opens the first picture, with the last ones you
  worked on below it; or drop a picture on the window, or paste one. Until something is open the panel says so instead of showing dead
  controls.

## Why it exists

Most PNG-to-SVG tools are web pages that upload your file, or vectorisers that
produce a thousand tiny polygons. png2svg is a single Windows program that:

- keeps every pixel on your disk,
- emits real curves instead of a polygon soup,
- and gives you the cleanup tools you actually need afterwards.

## What you can do

| | |
|---|---|
| **Open** | PNG, JPEG and BMP, any size. `Ctrl+O`, drag a file onto the window, paste a picture or a copied file with `Ctrl+V`, or pick one from *File → Open recent*. Several files or a folder dropped at once go to the batch window. `Esc` stops a picture that takes too long to load. |
| **Auto** | A new picture gets its own settings without a click: flat artwork keeps exactly the colours it has and sharp corners, a photo gets a small palette and a cleanup that grows with its size. The panel says what was chosen. The first slider or preset you touch takes over, *Auto* brings it back. |
| **Reduce** | 2 to 254 colours, with a live palette. Fold small colours into their surroundings in one undoable step. |
| **Trace** | Spline (default) or polygon, with corner threshold, detail, splice, fit error and drop-area controls. The outlines are cached, so dragging a slider re-fits them instead of walking the picture again: 12 ms instead of 78 ms on a 900×900 picture with 24 colours. |
| **Presets** | *Logo*, *Icon*, *Photo*, *Scan* and *Lineart* in the window — the same bundles as `--preset`. A preset that only changes the curves keeps your merges; one that needs a new palette says so and drops them. |
| **Fixed palette** | *Palette → From file…* snaps every pixel to the colours in a file (one per line, or separated by commas), so a brand colour cannot drift. *Clear* gives the colours back to the image. |
| **File size** | *Plain*, *Relative* and *Compact* change only the text of the SVG, never its shape. The window shows the size after the change. |
| **Select** | Click an area to select it. Scroll zooms around the pointer, and a right drag moves the picture (`Space`+drag and the middle button do the same). `Shift`+scroll grows or shrinks the selection. *Select holes* (`H`) adds every area that sits completely inside the selection — the specks a big field leaves behind — so one *Merge selection* or *Remove area* takes the whole field. |
| **Clean** | Merge selection, remove an area, remove a colour, remove the background — each one really edits the pixels, not just the preview. |
| **Preview** | Raster, overlay and vector view of the same buffer, so what you see is what the SVG contains. |
| **Gradients** | *gradients* folds a ramp of nested or side-by-side colour bands into one path with a smooth gradient, so a photo stops looking like rings. It needs three bands that touch, sit inside each other (radial) or in a row (linear), shrink by at least 20 % each and step by less than 10 in colour distance, so a two-colour logo never folds. On a grey ramp with 16 colours: 16 paths and 2640 bytes become 1 path and 1296 bytes (`--gradients`). |
| **Half transparent** | A picture that is partly translucent keeps its alpha in the SVG: the palette colour of an area carries the most common alpha of its pixels, and the path gets `fill-opacity`. The preview blends it over the checkerboard, exactly as a browser would. |
| **No seams** | Two neighbouring colours share an edge, and a renderer that anti-aliases leaves a light hairline in that seam. *Seam cover* gives every path a stroke of its own colour, under a pixel wide, so the seam is gone. No coordinate moves; set it to 0 and the file is exactly as before (`--seam-cover`). |
| **Fewer curves** | *Simplify* merges two neighbouring curves into one when a single curve stays within the set distance — a small setting drops the short curves a tight fit error produces. The outline stays where it was; the file gets shorter (`--simplify`). |
| **Tool rail** | The tools are drawn shapes, not letters: a marquee for select, a ring for circle colour, a handled curve for edge fix, an eraser for remove, a checkerboard frame for the background. Hover a button and the tooltip names it with its key (`Select (V)`). |
| **Start window** | The window opens where you left it: size and place are kept in `%LOCALAPPDATA%\png2svg\window.txt` and restored on the next start (1280 × 840 the first time instead of a full screen). The start screen names what to do and the two keys worth knowing; a session a close left behind is offered as a small panel inside the window, not as a second box in front of it. |
| **Window tests** | The window has tests that need no window: they build the real app from a bare `egui::Context`, draw frames headless and read back the texts, so the start screen, the restore offer, both panes and the keys are checked on every build. |
| **Compare** | The real pixels of the original and the result over one picture with a seam: drag the seam to wipe between them. *Split* shows two panes instead, with one zoom and one pan for both, and a white line between them so the two sides are clear. Toggle with *Compare* or in the *View* menu. |
| **Quality report** | *Quality* in the side panel measures how far the SVG strays from the picture: mean difference (`0` to `255`), the share of pixels that are clearly off, and the six worst 24 px cells. Click one of them and the view jumps to that place, at 3× or closer. |
| **Clean up slivers** | `--despeckle N` absorbs colour islands of up to N pixels into the neighbouring colour before tracing, so no microscopic areas survive. |
| **Drop the background** | `--remove-background` makes every area that touches the image edge transparent. The white *inside* a logo (letters, inner frame) stays, and so does a frame or outline around the picture — it only *surrounds* the picture instead of filling it. |
| **3D print** | *3D print* in the side panel writes an STL for the printer: thickness, width and height, and what the back looks like — flat, mirrored, or straight through. Every colour area rises one step (0.02 mm), so the slicer treats each one as its own surface while the whole piece stays one solid object. *Preview* opens the model in a 3D view in the picture's own colours: drag to turn it, scroll to zoom, *Reset view* to start again. While a heavy model turns, the picture is drawn at half size so it follows the hand, and it sharpens as soon as you let go (40 000 triangles: 7 ms instead of 46 ms per frame). Under the picture the **check** runs with the model and shows the facts a slicer cares about: *watertight* or how many edges are open, the volume in cm³, the size on the bed, and how many areas are narrower than a 0.4 mm nozzle, with the narrowest width. A hole in the surface turns that first line amber, so nobody finds out on the printer. The preview follows every change of the shape: move one point, change a colour or a size, and the model is built again, even when the number of areas stays the same. |
| **3MF with colours** | *Export 3MF with colours…* writes the same solid as a 3MF: one object on the plate with **one part per colour**, and each part carries its colour. PrusaSlicer, Orca and Bambu Studio then colour the print by themselves, instead of you painting every area by hand. If the background was removed, the base follows the outline of what is left: the print is the logo, not the rectangular canvas. |
| **Export** | `Ctrl+S`, or *Save as…* (`Ctrl+E`) for a chosen path. The message afterwards has *Show in folder*. `Ctrl+Shift+C` copies the SVG to the clipboard instead. A file that png2svg did not write itself is never replaced without a question. |
| **Batch** | *File → Batch convert…* asks for pictures (Ctrl+A takes a whole folder) and converts them all with the settings in the window (palette, curves, trace factor, blur), or with *Auto* for each picture on its own. Nothing is written until *Start*. The work runs beside the window, with a progress bar, the name of the current picture and a line per file with time and size. Each SVG goes next to its image, and a picture that already has one is skipped until *Replace SVG files that already exist* is on. |
| **Project file** | *File → Save project…* writes the working state to one `.pspj` file: the label map, the palette, the settings and the path of the picture. *Open project…* puts it back, merges and all. The label map is run-length encoded, so a 400×400 session is a few kB. |
| **Autosave** | The window writes its own copy to `%LOCALAPPDATA%\png2svg\autosave.pspj` about four seconds after a change. A crash, a forced kill or simply closing with unsaved work leaves that copy behind, and the next start asks *Restore it?*. Answer *No* and the copy is deleted. Saving a project on purpose deletes it too. |

Nothing is destructive: undo and redo cover every edit, including the remove
tools, and the menu names the step (*Undo Merge*, *Undo Remove background*).
*Re-trace*, the colour slider, a preset and a new palette all start the label map
over — when edits are on the stack they ask first, with the count of what would
be lost.

### Keys

| | |
|---|---|
| `Ctrl+O` `Ctrl+V` | open, paste a picture |
| `Ctrl+S` `Ctrl+E` `Ctrl+Shift+C` | export, save as, copy the SVG |
| `Ctrl+Shift+S` | save the project |
| `Ctrl+Z` `Ctrl+Y` | undo, redo |
| `1` `2` `3` | raster, overlay, vector |
| `C` | compare |
| `+` `-` `0` | zoom, fit |
| `V` `B` `E` `X` | select, circle colour, edge fix, remove |
| `M` `H` `Delete` | merge, select holes, remove area |
| `F1` or `?` | all keys |

</details>

## Install

> Skip the v1.11.0 Windows files: they did not match the listed release.

**Installer (recommended)** — [`png2svg-setup.exe`](https://github.com/tariktech7/png2svg/releases/latest/download/png2svg-setup.exe).
Per-user, no administrator rights, no console window. The setup opens a small
window: *Next* shows the install folder (*Browse…* picks another one) and three
boxes — *Start menu shortcut*, *desktop shortcut*, and *add to PATH* for the
command line. It installs to `%LOCALAPPDATA%\Programs\png2svg`, adds png2svg to
*Open with* for pictures without changing your default program, and uninstalls
from *Settings → Apps*.

Run a newer setup over an older one and it updates in place: it finds the folder,
keeps your shortcuts and settings, and works while png2svg is open (the window
you have open stays the old version until you start it again). The uninstaller
deletes only the files the setup wrote.

For a script or a software rollout:

```bat
png2svg-setup.exe /quiet
png2svg-setup.exe /quiet /dir="D:\Tools\png2svg" /desktop /path
png2svg-setup.exe /uninstall /quiet
```

| Switch | What it does |
|---|---|
| `/quiet` | Install or update without a window. Exit code 0 means it worked. |
| `/dir=<folder>` | Install there. |
| `/desktop` | Also a desktop shortcut. |
| `/nomenu` | No Start menu shortcut. |
| `/path` | Add the folder to the user's PATH. |
| `/uninstall` | Remove the program, the shortcuts and the registry entries. |

Every run writes `%TEMP%\png2svg-setup.log`.

**Portable** — [`png2svg-portable.zip`](https://github.com/tariktech7/png2svg/releases/latest/download/png2svg-portable.zip). Unzip anywhere and run `png2svg.exe`.
Nothing is written outside the folder you export to.

**Updates** — the program checks GitHub once at start. When a newer release
exists, a small box appears in the top-left corner of the window with *Install
now* and *Later*. *Install now* downloads the new version, closes the window,
replaces the old program and opens it again with the same image. *Later* hides
the box for this session; the next start asks again. No settings are touched,
and nothing is sent anywhere - the only request is a read of the public release
list.

**From source**

```bash
git clone https://github.com/tariktech7/png2svg
cd png2svg
cargo build --release
```

On Windows use the MSVC toolchain (`rustup default stable-msvc`); the window
needs the MSVC linker.

## Command line

The GUI is the program, but the engine is scriptable — useful for batches and
for CI:

```bash
png2svg convert logo.png --auto                          # logo.svg next to it
png2svg convert pictures -r --auto --out-dir svg         # a folder, subfolders kept
png2svg convert *.png --auto --skip-existing --jobs 8    # only what is new
png2svg convert logo.png --auto --compare check.png      # original | result as PNG
type logo.png | png2svg convert - --auto > logo.svg      # in cmd or a Unix shell
png2svg convert logo.png -o logo.svg --colors 8          # everything by hand
png2svg -h                                               # short help, --help for all
```

`--auto` looks at each picture and picks palette, trace factor and cleanup for
it. Every option you set yourself still wins, and so does a `--preset` or a
`png2svg.toml`.

- **Batches** run several pictures at once and report in the order of the input.
  One broken file does not stop the rest. `logo.png` and `logo.jpg` in one folder
  do not overwrite each other: one of them keeps its ending in the name.
- **`--json`** gives one object per file with the settings that were used, the
  size, the path count and two numbers for the fidelity: `meanError` (0 to 255)
  and `offShare`, the share of pixels clearly off.
- **`--check`** converts in memory and writes nothing, for CI.
- **Exit codes**: 0 all fine, 1 a picture failed, 2 a wrong option or a quality
  violation with `--check`.
- **Tab completion**: `png2svg completions powershell` or `bash` prints the script
  and its first line says how to load it. A misspelt option gets a suggestion.

A crest or logo with a few flat colours on a plain field has its own recipe.
The palette is fixed so nothing else can appear, the field goes away, and the
curves are fitted generously because the edge being followed is a pixel
staircase:

```bash
png2svg convert shield.png -o shield.svg \
  --palette '#1b181c,#ffffff,#e3001b' --kmeans 0 --remove-background \
  --upscale 4 --denoise 1.0 --min-area 30 --despeckle 20 \
  --fit spline --corner 45 --splice 45 --fit-error 6 --length 4
```

Measured on a 1200x1200 shield logo with 19 letters: 57 rings, 3 colours,
192 kB, 0.18 % of the pixels differ from the source (a 1-px band along the
edges), about 3.8 s. The same recipe is `badge: true` in the MCP server.

A normal photo wants the opposite: fewer colours and more cleanup, so the
result reads as a clean drawing instead of a pile of specks.

```bash
png2svg convert photo.jpg -o photo.svg \
  --colors 16 --denoise 1.4 --upscale 2 --min-area 30 --despeckle 48 \
  --fit spline --corner 55 --splice 45 --fit-error 4 --length 3
```

Measured on a 1280x1700 street photo: 4 981 rings, 60 self-crossings, 3.9 MB,
about 1 s. The same picture with 48 colours and no denoise gave 9 153 rings and
5.3 MB.

`png2svg file.png` opens the editor with that file. No arguments opens the
editor empty.

## Print it in 3D

`--stl` writes the same picture as a printable model instead of an SVG. The
window does it too: *3D print* in the side panel, then *Preview* to look at the
model or *Export STL…* to write it.

```bash
png2svg convert logo.png --stl --width-mm 80 --thickness-mm 3 -o logo.stl
png2svg convert logo.png --stl --width-mm 80 --height-mm 40 -o logo.stl
png2svg convert logo.png --stl --width-mm 80 --back mirror -o logo.stl
png2svg convert logo.png --3mf --width-mm 80 -o logo.3mf
```

| Flag | What it does |
|---|---|
| `--stl` | Write an STL. The output path takes `.stl`, or `-o` names it. |
| `--thickness-mm` | How solid the base is, 0.4 to 10 mm. Default 3. The colours sit on top of it, so the print is thicker than this by the height of the relief. |
| `--width-mm` / `--height-mm` | The size on the print bed. One number keeps the proportions, both stretch the picture on purpose. With neither, the longer side becomes 100 mm. |
| `--step-mm` | How far each colour area rises above the one below it. Default 0.02. |
| `--back` | `flat` (default): the back is a plain plate. `mirror`: the picture again on the back, readable from behind. `through`: the picture goes through the whole piece, so it reads the wrong way round from behind. |
| `--3mf` | Write a 3MF instead of an STL: the same solid, one object with a part per colour, and the colour written down so the slicer colours it. `-o logo.3mf` does the same. |

`--3mf`, or *Export 3MF with colours…* in the window, writes the same solid as a
3MF: one object on the plate with one part per colour, and every part carries its
colour. PrusaSlicer, Orca and Bambu Studio colour the print by themselves from
that, so nobody has to paint each area in the slicer. The 3MF is a small ZIP of
XML, stored without compression, so the engine needs no extra library for it.

The result is one solid. The base plate holds it together, and each colour area
sits on its own height, so the slicer sees a separate surface for every colour —
no second object, no glued parts. With `--remove-background` the base is the
outline of the remaining picture instead of the whole rectangle, so a logo prints
as the logo and not as a plate the size of the picture.

A 3D run also reports the size, the height range and how the picture was scaled.
When an area is narrower than a 0.4 mm nozzle it says so: `thin areas : 2
narrower than 0.40 mm (thinnest 0.31 mm)`. The same two facts are in the window,
under the preview picture. The front faces up and reads the right way
round on the build plate, and the model is exactly the width and height you
asked for.

A photo would become thousands of islands no nozzle could print, so a picture
with more than 2000 printable areas is refused with a hint: raise `--min-area`,
lower `--colors`, or print a simpler picture. Areas below 0.01 mm² are dropped
anyway, and a traced outline is simplified well under a nozzle width before it
is triangulated.

## How it works

```
image bytes → RGBA raster → palette reduction → binary mask per colour
            → contour tracing → spline fitting → SVG document
```

- **Palette reduction** — median cut over the image's own colours, then
  nearest-colour assignment, so palette size is honest rather than guessed.
- **Contour tracing** — Moore-neighbour boundary walk on the masks, holes kept
  as separate subpaths with `fill-rule="evenodd"`.
- **Spline fitting** — least-squares cubic Bézier fitting with a corner test,
  which is why straight edges stay straight and round shapes stay round.
- **Editor edits** — operate on the label map, then re-trace only what changed.

- **Big pictures** — a trace is held to 24 megapixels. A larger photo is traced
  smaller, and the output keeps the same shape with fewer coordinates in it, so
  the work and the memory stay bounded. `--upscale` above that limit is dropped
  to the largest factor that still fits.
- **All cores** — every colour is its own mask, so one thread traces each
  colour, fits its curves and counts its rings. The window reads and traces a
  file on a worker thread, so it keeps answering while a 4000 x 6000 photo is
  prepared.

The whole engine is dependency-free Rust; `eframe`/`egui` draws the window and
`windows-sys` supplies the two native file dialogs. That is the complete
dependency list.

Set `PNG2SVG_TIMING=1` to print how long each stage took to stderr. A 4000 x 6000
photo with 16 colours takes about eight seconds: decode 2 s, quantise 1.5 s,
trace 2.2 s, SVG 2.4 s.

## Build the release artifacts

```bat
tools\package.bat
```

Builds `dist\png2svg-portable.zip` and `dist\png2svg-setup.exe`.

## Tests

```bash
cargo test --release
```

The suite covers decoding, palette reduction, tracing invariants (closed rings,
consistent winding), spline fitting, every editor operation, the command line and
the SVG writer. The setup program has its own: `cargo test --release` in
`installer`.

## License

MIT — see [LICENSE](LICENSE).
