# png2svg

**Pictures to clean SVG, PDF, DXF, stickers and 3D prints. On your machine, in seconds.**

Open a picture (PNG, JPEG, WebP, HEIC, AVIF, GIF, TIFF, BMP or ICO) and the vector graphic is there. Click a colour to tidy it up, export. No upload, no account, no credits.

**[Download for Windows](https://github.com/tariktech7/png2svg/releases/latest)** · [Command line](docs/CLI.md) · [AI / MCP](docs/MCP.md) · [Build from source](#build-from-source) · [MIT license](LICENSE) · [Code signing policy](CODE_SIGNING.md)

Like it? [Buy me a coffee](https://paypal.me/TarikCiftci)

![png2svg: two colours of a badge picked with Ctrl+click, merge and remove right below the palette and in the bar over the picture](docs/img/colours.png)

## What makes it different

- **Faithful from the first try.** Every picture gets the settings that suit it. Flat artwork keeps exactly the colours it has and its sharp corners. Borders are read to a fraction of a pixel from the soft edge pixels, so curves sit where the picture has them, not on the pixel staircase.
- **Gradients, not bands.** A smooth sky or a shaded surface becomes one linear or radial gradient instead of a stack of flat stripes.
- **Colours you tidy with a click.** Click a colour in the palette or in the picture, Ctrl+click more, and *Merge* or *Remove* is right there. Drag one colour onto another to merge them. Everything not picked is dimmed, so you see what you are about to change.
- **See it before you export.** *Split* puts a slider between the original and the SVG, *Side by side* shows both, and holding `O` flashes the original.
- **The file you need.** SVG, PDF, EPS, DXF for laser and CNC, PNG in any size, ICO. Or copy the result straight into Word, a chat or Figma.
- **Turn it into something.** A sticker with a border and a cut line, a page to paint by numbers, or plain outlines.
- **Print it in 3D.** One click to a 3MF with one part per colour, so Bambu Studio or PrusaSlicer colours it by itself, or an STL with a raised relief.
- **Private and fast.** Everything runs locally on all cores. A 2-megapixel photo takes one to two seconds, a logo a fraction of one.

![A sticker with its border and the cut line around it](docs/img/sticker.png)

![Split view: the original on the left, the SVG with its gradient sky on the right](docs/img/split.png)

## Install

**[Microsoft Store](https://apps.microsoft.com/detail/9PLBSM523LWQ)**: signed by Microsoft, installs without a warning and keeps itself up to date. A new version arrives there a few days after it is out here.

Or run `png2svg-setup.exe` from the link below, or `winget install tariktech7.png2svg` (once accepted). See [winget submission and testing](docs/WINGET.md).

**[`png2svg-setup.exe`](https://github.com/tariktech7/png2svg/releases/latest/download/png2svg-setup.exe)**: per user, no administrator rights. It installs to `%LOCALAPPDATA%\Programs\png2svg`, adds png2svg to *Open with* for pictures without changing your default program, and uninstalls from *Settings → Apps*. A newer setup run over an older one updates it in place, also while png2svg is open.

**[`png2svg-portable.zip`](https://github.com/tariktech7/png2svg/releases/latest/download/png2svg-portable.zip)**: unzip anywhere and start `png2svg.exe`.

The program looks for a newer release once at start (a read of the public release list, nothing is sent) and offers *Install now* or *Later*.

**"Windows protected your PC"?** Until the code signing through SignPath Foundation is in place ([policy](CODE_SIGNING.md)), the downloads here are unsigned, so Windows SmartScreen does not know them and asks first. Click *More info*, then *Run anyway*. Microsoft Defender finds nothing in them; you can check every file against the source, which is all here. The [Microsoft Store version](https://apps.microsoft.com/detail/9PLBSM523LWQ) is signed by Microsoft and installs without that question.

<details>
<summary>Setup switches for scripts and rollouts</summary>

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
</details>

## How to use it

1. **Open** a picture: drop it on the window, `Ctrl+O`, or paste it with `Ctrl+V`.
2. **Tidy the colours**: click, `Ctrl+click`, then `M` merges and `Delete` removes. `R` changes a colour, `G` removes the background. *Areas* on the left picks single shapes instead of whole colours.
3. **Export**: pick a format, and `Ctrl+S` writes the file next to the picture. *Turn it into* makes stickers and pages to paint. The *3D print* section of the panel shows the model and writes STL or 3MF.

`F1` lists every key. `Ctrl+Z` undoes anything.

![3D preview of a badge before it is written as a 3MF with one part per colour](docs/img/print.png)

## Command line

```powershell
png2svg convert logo.png                         # logo.svg next to it
png2svg convert pictures -r --out-dir svg        # a whole folder
png2svg convert logo.png --format pdf            # also eps, dxf, png, ico
png2svg convert logo.png --make sticker --remove-background
png2svg convert badge.png --3mf --width-mm 80    # for the 3D printer
png2svg convert logo.png --colors 6 --remove-background
```

Settings are picked per picture; every option you set by hand wins. Presets, a `png2svg.toml` per project, JSON output and exit codes for scripts: see **[docs/CLI.md](docs/CLI.md)**.

## AI assistants (MCP)

`mcp/server.js` lets an assistant such as Claude convert pictures for you: *"Turn this badge into an 80 mm multicolour 3MF"*. It gets back a small picture of original and result, so it can judge the result itself. Plain Node, no dependencies. Setup and tools: **[docs/MCP.md](docs/MCP.md)**.

## How it works

```
picture → colours per pixel (Oklab, edges read apart) → shared borders between areas
        → sub-pixel border from the soft edge pixels → corners → Bézier fit
        → gradients for smooth ramps → SVG
```

Neighbouring areas share one border, so there are no gaps or overlaps between them. The engine is dependency-free Rust; `eframe`/`egui` draws the window and `windows-sys` supplies the file dialogs. Pictures other than PNG, JPEG, BMP and ICO are read by the decoders of Windows; HEIC and AVIF need the free extensions from the Microsoft Store where Windows does not have them yet. `PNG2SVG_TIMING=1` prints how long each step took.

Known limit: a soft glow over a sky that already runs from one colour to another (a sunset haze) is neither one straight nor one round gradient, and still shows steps.

## Build from source

```powershell
git clone https://github.com/tariktech7/png2svg
cd png2svg
cargo build --release
cargo test --release
```

On Windows use the MSVC toolchain (`rustup default stable-msvc`). `tools\package.bat` builds the setup program and the portable zip into `dist\`. The setup has its own tests: `cargo test --release` in `installer`. The MCP server: `node mcp/test.js`.

## License

MIT, see [LICENSE](LICENSE).
