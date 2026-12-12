# INTERFACES.md — Eingefrorene Verträge

**Eigentümer:** A1 (`architect`). **Status:** nach Welle 1 **eingefroren**
(siehe `docs/AGENT-PLAN.md` §8.6). Danach sind Änderungen an diesen Verträgen nur
noch über den Lead möglich. Dieses Dokument ist die alleinige Grundlage, gegen die
**A2 (UI)**, **A4 (Settings)**, **A5 (Converter)** und **A6 (3D)** bauen.

Alle Signaturen sind aus `src/**` kopiert und gegen den Quelltext verifiziert. Wo
die README von diesem Dokument abweicht, gilt `src/**`.

---

## 1. Geltungsbereich

* **Rust-Modulgrenzen + öffentliche Funktionen** (§2) — der Compile-Vertrag
  zwischen den Modulen. A5/A6 dürfen Körper ändern, aber **keine Signaturen**
  ohne Absprache mit A1/Lead.
* **HTTP-API** (§3) — der Wire-Vertrag zwischen `server.rs` und der eingebetteten
  Oberfläche (`src/web/*`). A2 ist alleiniger Eigentümer *neuer* Routen.
* **Auswahlmasken-Wire-Format** (§4) — das Bit-Layout, das Rust und JS teilen.

Nicht enthalten: interne `fn` (privat), Test-Only-`fn` (`#[cfg(test)]`), und die
CLI-Flag-Semantik (dafür ist `docs/PARAMS.md` die Quelle der Wahrheit).

---

## 2. Rust-Modulgrenzen (öffentliche API)

Notation: `mod` = Modulpfad relativ zu `crate::`. „pub" bedeutet vom Rest des
Crates aus sichtbar (nicht notwendig vom Binary). Die `main.rs`-Deklarationen
(`mod cli; mod curve; …`) machen alle zu Crate-Modulen.

### 2.1 `cli` (`src/cli.rs`)

```rust
pub const VERSION: &str;                 // = env!("CARGO_PKG_VERSION")

pub enum CliError { Help(String), Version(String), Message(String) }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FitMode { Polygon, Spline }

#[derive(Clone, Debug)]
pub enum Command {
    Convert,
    Serve { input: PathBuf, port: u16, open_browser: bool },
}

#[derive(Clone, Debug)]
pub struct Config {
    pub command: Command,
    pub inputs: Vec<PathBuf>,
    pub output: Option<PathBuf>,
    pub mode: quantize::Mode,
    pub colors: usize,
    pub bw_threshold: f64,
    pub fg: Option<image::Rgba>,
    pub alpha_threshold: u8,
    pub fit: FitMode,
    pub tolerance: f64,
    pub smooth: u32,
    pub corner_deg: f64,
    pub length_threshold: f64,
    pub splice_deg: f64,
    pub fit_error: f64,
    pub min_area: f64,
    pub precision: usize,
    pub background: Option<image::Rgba>,
    pub include_size: bool,
    pub scale: f64,
    pub kmeans: u32,
    pub json: bool,
    pub quiet: bool,
    pub report: bool,
}
impl Default for Config { /* colors=16, fit=Spline, corner=60, length=4,
                           splice=45, fit_error=10, min_area=2, precision=2,
                           include_size=true, scale=1, kmeans=4, … */ }
impl Config {
    pub fn command_opens_browser(&self) -> bool;
    pub fn fit_params(&self) -> curve::FitParams;   // baut FitParams aus den CLI-Werten
}

pub fn help_text() -> String;
pub fn parse(args: Vec<String>) -> Result<Config, CliError>;
```

`Config::fit_params` (`cli.rs:116-125`) setzt: `corner_threshold = corner_deg`,
`length_threshold`, `max_iterations = 10`, `splice_threshold = splice_deg`,
`outset_ratio = 8.0`, `fit_error`. **Vertrag für A5:** neue Kurvenparameter müssen
hier durchgereicht werden.

### 2.2 `image` (`src/image.rs`)

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgba { pub r: u8, pub g: u8, pub b: u8, pub a: u8 }
impl Rgba {
    pub const TRANSPARENT: Rgba;
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self;
    pub fn to_hex(self) -> String;          // "#rrggbb", Alpha wird fallengelassen
    pub fn luma(self) -> f64;               // Rec.709
    pub fn dist2(self, o: Rgba) -> f64;     // luma-gewichteter quadrat. Abstand
}
pub fn parse_color(s: &str) -> Option<Rgba>;   // #rgb, #rrggbb, rgb(r,g,b), white/black, none/transparent

#[derive(Clone, Debug)]
pub struct Image { pub width: usize, pub height: usize, pub pixels: Vec<Rgba> }
impl Image {
    pub fn blank(width: usize, height: usize) -> Self;
    pub fn set(&mut self, x: usize, y: usize, px: Rgba);
}
```

### 2.3 `quantize` (`src/quantize.rs`)

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode { Color, Bw }

pub struct Options {
    pub mode: Mode,
    pub colors: usize,
    pub alpha_threshold: u8,
    pub bw_threshold: f64,
    pub fg: Option<Rgba>,
    pub kmeans_iterations: u32,
}

pub struct Quantized {
    pub palette: Vec<Rgba>,   // nach absteigender Fläche sortiert
    pub labels: Vec<i32>,    // -1 = transparent
    pub width: usize,
    pub height: usize,
}

pub fn quantize(img: &Image, opts: &Options) -> Quantized;
```

Intern (privat, hier nur der Vollständigkeit halber): `median_cut`, `refine`
(k-Means), `dedupe`, `make_box`, `average_color`. **Vertrag für A4:** neue
Quantisierungsmodi werden als `Mode`-Variante + `Options`-Feld eingeführt.

### 2.4 `png` (`src/png/mod.rs` + Untermodule)

```rust
// Re-Exporte aus src/png/mod.rs:
pub use decoder::decode_png;   // => pub fn decode_png(data: &[u8]) -> Result<Image, String>
pub use encode::encode_rgba;   // => pub fn encode_rgba(width, height, pixels: &[Rgba]) -> Vec<u8>
```

* `decode_png` (`src/png/decoder.rs:355`) parst IHDR/PLTE/tRNS/IDAT/IEND,
  unterstützt Farbtypen 0/2/3/4/6, Bit-Tiefen 1/2/4/8/16, Adam7-Interlacing.
* `encode_rgba` (`src/png/encode.rs:12`) schreibt 8-bit-RGBA, Filter 0, ein
  `IDAT` mit **Stored**-DEFLATE-Blöcken (zlib `0x78 0x01`).
* Interne Decoder-Funktionen (`parse_ihdr`, `unfilter`, `reconstruct`,
  `sample_to_rgba`, `pass_layout`, `paeth`, `scale`, `expand_row`) sind privat.
* `src/png/inflate.rs::zlib_decompress` ist `pub`, aber **nicht** auf
  `crate::png` re-exportiert — nur intern von `decode_png` genutzt.

### 2.5 `trace` (`src/trace.rs`)

```rust
pub type Point = (f64, f64);   // (x, y), y wächst nach unten

pub fn trace_rings(mask: &[bool], w: usize, h: usize, min_area: f64) -> Vec<Vec<Point>>;
pub fn trace_mask(mask: &[bool], w: usize, h: usize, tolerance: f64,
                  smooth: u32, min_area: f64) -> Vec<Vec<Point>>;
pub fn trace_mask_spline(mask: &[bool], w: usize, h: usize,
                         params: &curve::FitParams, min_area: f64)
                         -> Vec<Vec<curve::Cubic>>;
```

Intern (privat): `walk_loop`, `polygon_area`, `simplify_closed`, `dp`,
`chaikin`, `dedupe_consecutive`, `BitSet`, Richtungs-Konstanten `N/E/S/W`.
`trace_mask_spline` leitet `clockwise` aus `polygon_area(&ring) > 0.0` ab
(`trace.rs:176`) — **nicht** aus der Verschachtelungstiefe (siehe
`docs/adr/ADR-0003.md` Falle c).

### 2.6 `curve` (`src/curve.rs`)

```rust
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pt { pub x: f64, pub y: f64 }
impl Pt {
    pub const fn new(x: f64, y: f64) -> Self;
    // Methoden sub/add/scale/dot/norm/normalized (alle privates Inline)
}
impl From<trace::Point> for Pt { /* Pt::new(p.0, p.1) */ }

pub type Cubic = [Pt; 4];   // [start, control1, control2, end]

#[derive(Clone, Copy, Debug)]
pub struct FitParams {
    pub corner_threshold: f64,   // rad
    pub length_threshold: f64,   // px
    pub max_iterations: usize,
    pub splice_threshold: f64,   // rad
    pub outset_ratio: f64,
    pub fit_error: f64,         // px
}
impl Default for FitParams { /* 60°, 4px, 10, 45°, 8.0, 10px */ }

pub fn fit_ring(ring: &[Pt], clockwise: bool, p: &FitParams) -> Vec<Cubic>;

// Metriken (von pipeline::analyse genutzt):
pub fn cubic_kink(chain: &[Cubic], spacing: f64) -> (f64, f64);     // (mean, max) in Grad
pub fn polyline_kink(poly: &[Pt], spacing: f64) -> (f64, f64);
pub fn count_self_intersections(chain: &[Cubic], per_curve: usize) -> usize;
```

`fit_ring` ist der Einstieg der 7-Stufen-Pipeline. `flatten`, `resample_closed`
sind privat; `max_radial_deviation` ist `#[cfg(test)]` (nur Tests). **Vertrag
für A5:** `FitParams` ist die einzige Stellschraube für das Fitting; `fit_error`
ist die harte Genauigkeitsgrenze.

### 2.7 `svg` (`src/svg.rs`)

```rust
pub enum Ring { Polygon(Vec<trace::Point>), Cubic(Vec<curve::Cubic>) }
pub struct Layer { pub color: image::Rgba, pub rings: Vec<Ring> }
pub struct Options {
    pub width: usize,
    pub height: usize,
    pub precision: usize,
    pub include_size: bool,
    pub scale: f64,
    pub background: Option<image::Rgba>,
}
pub fn render(layers: &[Layer], opts: &Options, title: Option<&str>) -> String;
```

Jedes `Layer` wird zu genau einem `<path fill="…" fill-rule="evenodd" d="…">`.
`Ring::Polygon` → `M/L/Z`, `Ring::Cubic` → `M/C/Z` (beide in dasselbe `d`).

### 2.8 `pipeline` (`src/pipeline.rs`)

```rust
#[derive(Clone, Copy, Debug, Default)]
pub struct Geometry {
    pub rings: usize,
    pub segments: usize,
    pub mean_kink_deg: f64,
    pub worst_kink_deg: f64,
    pub self_crossings: usize,
    pub excluded: usize,    // canvas-border-Ringe, aus der Statistik gelassen
}

pub fn build_layers_from(labels: &[i32], palette: &[image::Rgba],
                         w: usize, h: usize, cfg: &cli::Config) -> Vec<svg::Layer>;
pub fn geometry_counts(layers: &[svg::Layer]) -> (usize, usize);  // (rings, segments)
pub fn is_canvas_border(r: &svg::Ring, w: usize, h: usize) -> bool;
pub fn analyse(layers: &[svg::Layer], w: usize, h: usize) -> Geometry;
pub fn render(q: &quantize::Quantized, cfg: &cli::Config, title: Option<&str>)
              -> (String, Vec<svg::Layer>);
pub fn render_from(labels: &[i32], palette: &[image::Rgba], w: usize, h: usize,
                   cfg: &cli::Config, title: Option<&str>) -> (String, Vec<svg::Layer>);
```

`build_layers_from` nimmt die **Label-Karte direkt** (kein Klon) — der Editor
übergibt `editor.labels`, damit Vorschau = Batch (`pipeline.rs:31-37`).

### 2.9 `editor` (`src/editor.rs`)

```rust
pub const NO_COMPONENT: u32;   // = u32::MAX

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bbox { pub x0: usize, pub y0: usize, pub x1: usize, pub y1: usize }

#[derive(Clone, Debug)]
pub struct Component { pub label: i32, pub area: usize, pub bbox: Bbox }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expand { Touching, FragmentsOnly }

pub struct Editor {
    pub width: usize,
    pub height: usize,
    pub palette: Vec<image::Rgba>,
    pub labels: Vec<i32>,          // -1 = transparent
    // comp_of / components / adjacency / undo / redo / undo_limit sind privat
}
impl Editor {
    pub fn new(q: &quantize::Quantized) -> Self;
    pub fn components(&self) -> &[Component];
    pub fn component(&self, id: u32) -> Option<&Component>;
    pub fn neighbours(&self, id: u32) -> &[u32];
    pub fn component_at(&self, x: usize, y: usize) -> Option<u32>;
    pub fn components_with_label(&self, label: i32) -> Vec<u32>;
    pub fn grow(&self, sel: &[u32], rings: usize, mode: Expand, seed_area: usize) -> Vec<u32>;
    pub fn shrink(&self, sel: &[u32], rings: usize) -> Vec<u32>;
    pub fn touching_closure(&self, sel: &[u32]) -> Vec<u32>;
    pub fn merge(&mut self, sel: &[u32], label: i32) -> Result<(), String>;
    pub fn undo(&mut self) -> bool;
    pub fn redo(&mut self) -> bool;
    pub fn can_undo(&self) -> bool;
    pub fn can_redo(&self) -> bool;
    pub fn render_image(&self) -> Vec<image::Rgba>;
    // rebuild() ist privat
}
```

**Vertrag:** `merge` ist no-op (kein Undo-Eintrag) wenn alle ausgewählten
Komponenten bereits `label` tragen (`editor.rs:256-258`). `render_image` malt die
Label-Karte mit der Palette; transparente Pixel bleiben transparent.

### 2.10 `server` (`src/server.rs`)

```rust
pub fn run(input: &Path, port: u16, cfg: &cli::Config) -> Result<(), String>;
```

Alle übrigen Typen (`Session`, `handle`, `route`, `state_json`, `mask_bits`,
`base64`, …) sind **privat**. A2 darf neue Routen nur *innerhalb* `route`
hinzufügen und muss sie in §3 dieses Dokuments spiegeln.

---

## 3. HTTP-API (vollständiges Routenverzeichnis)

Server: handgeschriebener HTTP/1.1, bindet **nur `127.0.0.1`**, ein Client,
jede Antwort ein `Content-Length`-Body + `Connection: close`
(`server.rs:751-770`). Anfrage-Query wird in `parse_query` (`server.rs:709`)
zerlegt (percent-decodiert, `+` → Leerzeichen). Antworten sind JSON mit
`"ok":true` (außer statische Assets).

### 3.1 GET-Routen

| Route | Query | Antwort | Inhalt |
|---|---|---|---|
| `GET /` , `GET /index.html` | – | `200 text/html` | eingebettetes `index.html` |
| `GET /app.js` | – | `200 text/javascript` | eingebettetes `app.js` |
| `GET /style.css` | – | `200 text/css` | eingebettetes `style.css` |
| `GET /api/image.png` | – | `200 image/png` | `png::encode_rgba(w, h, editor.render_image())` — das **quantisierte** Raster (nicht das Original) |
| `GET /api/svg` | – | `200 image/svg+xml` | `session.svg` (Live-Vorschau) |
| `GET /api/state` | – | `200 application/json` | `state_json` (siehe §3.3) |
| `GET /api/hover` | `x`, `y` (float) | `200 application/json` | siehe §3.4 |

`/api/hover`: bei `x<0 || y<0` → `{"ok":true,"id":null}`. Sonst, wenn eine
Komponente unter `(x,y)` liegt:

```json
{"ok":true,"id":<u32>,"area":<usize>,"label":<i32>,"colour":"#rrggbb",
 "bbox":[<x0>,<y0>,<x1>,<y1>],"bits":"<base64>"}
```
`bits` ist die 1-Bit-Maske **nur dieser einen** Komponente (§4).

### 3.2 POST-Routen

| Route | Body/Query-Parameter | Wirkung | Antwort |
|---|---|---|---|
| `POST /api/select` | `x`,`y` (float), `mode`∈`replace\|add\|toggle\|keep`, `wheel` (int, ±), `shift`(0/1), `touching`(1), `sameLabel`(i32), `clear`(1) | Auswahl setzen/wachsen/schrumpfen (siehe §3.5) | `state_json` |
| `POST /api/merge` | `label` (i32, **optional**) | Merge der Auswahl in `label`; Default = Seed-Farbe; danach Auswahl geleert | `state_json` |
| `POST /api/remove-colour` | `label` (i32, Pflicht) | `editor.remove_label(label)` — alle Pixel dieser Farbe werden **transparent** (`-1`), die Palette behält den Slot; Auswahl geleert | `state_json` |
| `POST /api/remove-selection` | – (nutzt `session.selection`) | `editor.remove_components(sel)` — nur die gewählten Flächen werden transparent | `state_json` |
| `POST /api/remove-background` | `x`,`y` (optional) | `editor.border_components()` + Komponente unter `x,y` werden transparent | `state_json` |
| `POST /api/undo` | – | `editor.undo()`; bei Erfolg Auswahl geleert + `raster_version++` | `state_json` |
| `POST /api/redo` | – | `editor.redo()`; wie undo | `state_json` |
| `POST /api/params` | `fit`∈`spline\|polygon`, `corner`,`length`,`splice`,`fitError`,`minArea`,`tolerance`,`smooth` (float) | mutiert `cfg` (geclamped), rendert neu — **ohne** `raster_version` zu erhöhen | `state_json` |
| `POST /api/requantize` | `colors` (int, 2..=254) | neu quantisieren aus `source`, `Editor` neu aufbauen, Auswahl geleert | `state_json` |
| `POST /api/save` | – | schreibt `session.svg` neben Eingabe (oder `-o`); Elternordner wird ggf. erzeugt | `{"ok":true,"path":"…","bytes":<usize>}` |

Alle POST-Routen (außer `save`) antworten mit `state_json`. Fehler → `500` mit
`text/plain` (Body = Fehlermeldung).

### 3.3 `state_json` (Antwortform aller POST + `/api/state`)

```json
{ "ok": true,
  "version": <u64>,
  "rasterVersion": <u64>,
  "width": <usize>, "height": <usize>,
  "name": "<dateiname>",
  "palette": ["#rrggbb", …],
  "components": <usize>,
  "selection": [<u32>, …],
  "selCount": <usize>,
  "selPixels": <usize>,
  "seed": <u32|null>,
  "seedLabel": <i32|"null">,
  "canUndo": <bool>, "canRedo": <bool>,
  "selBits": "<base64>",
  "transparentPixels": <usize>, "hasTransparency": <bool>,
  "geometry": { "rings":<usize>, "segments":<usize>,
                "meanKink":<f64>, "worstKink":<f64>,
                "crossings":<usize>, "excluded":<usize> },
  "params": { "fit":"spline|polygon", "corner":<f64>, "length":<f64>,
              "splice":<f64>, "fitError":<f64>, "minArea":<f64>,
              "tolerance":<f64>, "smooth":<u32>, "colors":<usize> }
}
```

`selBits` = `selection_bits()` (§4) der **gesamten** aktuellen Auswahl.
`version` erhöht sich bei jedem Re-Render, `rasterVersion` nur bei
Label-Karten-Änderung (`server.rs:58-77`) — **der Client muss danach den
`/api/image.png`-Cache busten.**

### 3.4 `MAX_EDITOR_COLORS` und Server-Konstanten

* `MAX_EDITOR_COLORS = 254` (`server.rs:218`): `serve` lehnt `>254` Farben ab
  (Label-Karte ist ein Byte-Pixel). `MAX_GROWTH_STEPS = 128` begrenzt den
  Rückscroll-Verlauf.

### 3.5 Semantik von `POST /api/select`

`mode` (Default `replace`):
* `replace` — `selection = [component_at(x,y)]`, Seed gesetzt, Wachstums-History geleert.
* `add` — Komponente angefügt (falls neu), SeedInit bei erstem Treffer.
* `toggle` — an/abhängen.
* `keep` — nur Cursor-Position liefern, bestehende Auswahl unangetastet (für erstes Scroll-Seeding).

`wheel != 0`: `rings = |wheel|`.
* `wheel > 0` → `editor.grow(sel, rings, expand, seed_area)` mit `expand =
  FragmentsOnly` wenn `shift`, sonst `Touching`; nur ein Schritt, der die Auswahl
  **änderte**, wird in `growth` protokolliert (für Rückscrollen).
* `wheel < 0` → zuerst `growth` rückwärts abspielen, Rest über `editor.shrink`.

Danach optional: `touching=1` → `touching_closure`; `sameLabel=<i32>` → alle
Komponenten dieser Farbe hinzufügen; `clear=1` → Auswahl leeren. Am Ende:
`selection` sortiert + dedupliziert.

---

## 4. Auswahlmasken-Wire-Format (1 Bit/Pixel)

Dies ist ein **Wire-Vertrag** zwischen Rust (`Session::mask_bits`,
`server.rs:102-127`) und JavaScript. Er wird auf beiden Seiten durch Tests
abgesichert (`server.rs::selection_mask_packs_msb_first_with_a_ceil_stride`).

**Kodierung:**

1. Ein Pixel = **1 Bit**. `1` = die Komponente (`include[id] == true`) liegt an
   dieser Stelle, `0` = sonst.
2. **MSB first** innerhalb eines Bytes: Bit für Pixel `x` in Zeile `y` sitzt in
   `bits[y * stride + x/8]` an Position `1 << (7 - (x % 8))`.
3. **Stride** = `ceil(w / 8)` = `(w + 7) / 8` Bytes pro Zeile, **ohne** Padding
   zwischen Zeilen.
4. Gesamtgröße = `stride * h` Bytes.
5. Das Byte-Array wird **Base64** (`server.rs::base64`, Standard-Alphabet
   `A–Za–z0–9+/`, `=`-Padding) kodiert und als JSON-String (`"bits"` /
   `"selBits"`) übertragen.

**Beispiel** (`w=10, h=2`, erste 3 Pixel der Zeile 0 markiert, danach Pixel 9
der Zeile 1):
* `stride = (10+7)/8 = 2` Bytes/Zeile.
* Auswahl `[0]`: `vec![0b1110_0000, 0, 0, 0]` (Byte 0: Bits 7,6,5 = Pixel 0,1,2).
* Auswahl `[1]` (Pixel `(9,1)`): `vec![0, 0, 0, 0b0100_0000]` (Zeile 1 = Byte-Index
  `1*2=2`, Pixel 9 → zweites Byte, Bit `7-(9%8=1)=6`).
* Beide: `vec![0b1110_0000, 0, 0, 0b0100_0000]`.

**Warum dieses Format?** Ein Mausrad-Schritt überträgt so wenige Kilobyte statt
eines Megabytes RGBA (`server.rs:96-101`). Die Bitreihenfolge ist der einzige
Punkt, an dem Rust und JS exakt übereinstimmen müssen — ein Drift zeigt sich als
diagonal verschmierter Selektions-Highlight.

---

## 5. Stabilitätszusagen

* **`Config` ist `Clone`** — der Server mutiert eine private Kopie; die CLI
  behält ihre eigenen Werte.
* **`render`/`render_from` sind rein** (kein Zustand, keine I/O außer String) —
  Batch und Editor teilen sie gefahrlos.
* **Label-Karte = Wahrheit.** Jede Geometrie wird nach jeder Edit neu aus
  `editor.labels` abgeleitet; es gibt keinen zweiten, veralteten Pfad-Zustand.
* **Determinismus:** gleiche Eingabe + gleiche `Config` → byte-identische SVG
  (quantize-Histogramm-Sortierung ist total geordnet, `quantize.rs:128-134`).
* **Kein `unsafe`, keine externen Crates** (`#![forbid(unsafe_code)]`, `main.rs:6`).
