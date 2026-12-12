# Design — png2svg-local

Dieses Dokument beschreibt die **bestehende** Architektur von `png2svg-local`
(the repository root). Es ist eine reine
Dokumentation: kein Code wurde geändert. Jede Aussage ist gegen den Quelltext
verifizierbar; die zitierten Zeilennummern beziehen sich auf den Stand des
Baseline-Commits `b17ad23`.

Die Maschine ist eine **null-Dependency**-Rust-Implementierung eines
PNG→SVG-Vektorisierers mit zwei Betriebsarten:

* **Batch** — `png2svg logo.png` konvertiert und schreibt eine `.svg`.
* **Editor** — `png2svg serve logo.png` startet einen lokalen HTTP/1.1-Server
  (`127.0.0.1`) mit eingebetteter Oberfläche und Live-Vorschau.

Geometrie-Kern ist ein Port der Spline-Pipeline aus
`visioncortex/vtracer` (Schneider least-squares kubische Bézier-Fitting).

---

## 1. Architekturüberblick

Das Programm ist in fachliche Module geteilt, die alle über `main.rs` als
`mod`-Deklarationen (main.rs:8-17) zusammengefasst werden. Die Trennung folgt
konsequent dem Datenfluss: **Dekodierung → Farbreduktion → Label-Karte →
Konturverfolgung → Geometrie-Fitting → SVG-Serialisierung**. Der Editor hängt
sich als Zustands- und Präsentationsschicht *hinter* die Label-Karte; er
bearbeitet nie Geometrie direkt, sondern lässt die Pipeline neu laufen.

```
            ┌────────────┐
 PNG-Bytes  │  png/      │  decode_png() / encode_rgba()
 ──────────▶│  decoder   │  (DEFLATE/zlib, Filter, Adam7, Bit-Tiefen)
            │  inflate   │
            │  encode    │
            └─────┬──────┘
                  │ Image (RGBA)
            ┌─────▼──────┐
            │ quantize   │  Mode::Color (Median Cut + k-Means) / Mode::Bw
            │            │  → Quantized { palette, labels, w, h }
            └─────┬──────┘
                  │ labels: Vec<i32>  (ein Palettenindex pro Pixel, -1 = transparent)
            ┌─────▼──────┐
            │ pipeline   │  build_layers_from()  (pro Palette-Ebene eine Maske)
            │            │  ── nur im Editor ──
            │ editor     │  Component-Graph, grow/shrink/merge, Undo (Label-Snapshots)
            └─────┬──────┘
                  │ Masken pro Ebene
        ┌─────────┼─────────────┐
   trace.rs     trace.rs       svg.rs
   trace_mask   trace_mask_    render() → <path fill-rule="evenodd">
   _spline()    polygon()      Layer { color, rings: Vec<Ring> }
        │            │
   curve.rs    curve.rs / trace.rs
   fit_ring()  simplify_closed()/dp(), chaikin()
   (7 Stufen)
        └─────────┬─────────────┘
            ┌─────▼──────┐
            │  svg       │  Ring::Cubic(Vec<Cubic>) | Ring::Polygon(Vec<Point>)
            └─────┬──────┘
                  │ String (SVG-Dokument)
            ┌─────▼──────┐
            │ main.rs    │  Batch: write; --report via pipeline::analyse()
            │ server.rs  │  Editor: Session im Mutex, HTTP-Routen, /api/*
            └────────────┘
```

`pipeline.rs` ist der gemeinsame Klebstoff: **beide** Betriebsarten rufen
`build_layers_from()` / `render_from()` / `analyse()` auf, sodass die
Editor-Vorschau definitionsgemäß nie von dem abweichen kann, was die
Kommandozeile schreiben würde (server.rs:9-11, pipeline.rs:1-5).

---

## 2. Datenfluss im Detail

### 2.1 Batch (`main::convert`, main.rs:124-170)

1. `fs::read` → `png::decode_png(&bytes)` (main.rs:127) → `Image`.
2. `quantize::quantize(&img, &QOptions)` (main.rs:137) → `Quantized`.
3. `pipeline::render(&q, &cfg, Some(title))` (main.rs:140) → `(document, layers)`.
   * `render` ruft `render_from` → `build_layers_from` → pro Ebene `trace_mask_*`.
4. `output_path_for` (main.rs:117) bestimmt Ziel (`.svg`-Erweiterung oder `-o`).
   Fehlende Ordner werden automatisch angelegt (main.rs:143-148).
5. Schreiben (main.rs:149). Statistik über `pipeline::geometry_counts` (main.rs:152).
6. Bei `--report`: `print_quality_report(&pipeline::analyse(...))` (main.rs:155).

Exit-Code: `0` bei Erfolg aller Dateien, `1` sobald eine Datei fehlschlägt
oder `serve` nicht startet (main.rs:207-213, 246-248).

### 2.2 Editor (`server::run`, server.rs:130-213)

1. PNG dekodieren, `quantize` (server.rs:142), `Editor::new(&q)` (server.rs:153).
2. `Session` anlegen (server.rs:155-167), `re_render()` (server.rs:168).
3. Server bindet **nur** `127.0.0.1:<port>` (server.rs:170-172, Default 8756,
   cli.rs:219), gibt die URL aus und öffnet ggf. den Browser.
4. Pro eingehendem TCP-Stream ein Thread (server.rs:195-211) → `handle` → `route`.
5. Jede Mutation (select/merge/undo/requantize) ruft `re_render` bzw.
   `re_render_after_edit` auf und antwortet mit `state_json`.

Der Editor **bearbeitet die Label-Karte** (`Editor.labels: Vec<i32>`) direkt;
die Geometrie wird nach jeder Änderung über `pipeline` neu abgeleitet
(editor.rs:9-11). Dadurch kann der Preview nie mit der geschriebenen Datei
streiten.

### 2.3 Label-Karte als zentrales Substrat

`Quantized.labels` ist ein flaches `Vec<i32>` mit einem Palettenindex pro Pixel
(`-1` = transparent). Darauf baut `editor::Editor` auf:

* `comp_of: Vec<u32>` — Komponenten-ID pro Pixel (`NO_COMPONENT = u32::MAX`,
  editor.rs:17).
* `components: Vec<Component>` — maximal 4-zusammenhängende Flächen gleicher
  Farbe (`{label, area, bbox}`, editor.rs:46-50).
* `adjacency: Vec<Vec<u32>>` — ungerichtete, deduplizierte Nachbarschaft
  (editor.rs:72). Beim Aufbau wird nur nach rechts/unten geschaut, damit jedes
  Paar genau einmal entsteht (editor.rs:383-407).

`rebuild()` (editor.rs:316-408) rechnet aus der Label-Karte neu: iterativer
Flood-Fill mit explizitem Stack (kein rekursiver, editor.rs:323-365) und
Adjazenz-Aufbau. Kosten O(Pixel) — bewusst statt inkrementeller Pflege, weil
ein Merge nur Regionen vereinen kann und das Neuaufbauen bei den bearbeiteten
Bildgrößen Millisekunden kostet (editor.rs:311-315).

---

## 3. Modulübersicht

### 3.1 `src/main.rs` (Eigentümer: Lead)
Einsteigpunkt und Batch-Pipeline. `#![forbid(unsafe_code)]` (main.rs:6).
Wichtigste öffentliche Einheiten: `convert(input, cfg) -> Result<Report, String>`
(main.rs:124), `main` (main.rs:172), `print_quality_report` (main.rs:91),
`output_path_for` (main.rs:117). `Report` (main.rs:27-38) fasst eine
Konvertierung zusammen.

### 3.2 `src/cli.rs` (Eigentümer: A4)
Handgeschriebener Parser ohne Fremd-Crate. Öffentlich:
* `VERSION: &str` (cli.rs:8, `env!("CARGO_PKG_VERSION")`).
* `enum FitMode { Polygon, Spline }` (cli.rs:18-23) — Geometrie-Backend.
* `enum Command { Convert, Serve { input, port, open_browser } }` (cli.rs:27-36).
* `struct Config { ... }` (cli.rs:41-66) — alle Flags; `Default` in cli.rs:68-97.
* `Config::command_opens_browser()` (cli.rs:105), `Config::fit_params() -> curve::FitParams`
  (cli.rs:116-125, setzt `max_iterations = 10`, `outset_ratio = 8.0`).
* `parse(args: Vec<String>) -> Result<Config, CliError>` (cli.rs:272),
  `parse_serve` (cli.rs:216), `help_text()` (cli.rs:128).
* `enum CliError { Help, Version, Message }` (cli.rs:10-14).

### 3.3 `src/image.rs`
Primitive: `struct Rgba { r,g,b,a }` (image.rs:5-10, `const TRANSPARENT`,
`new`, `to_hex` ohne Alpha, image.rs:20-22; `luma` Rec.709, image.rs:25-27;
`dist2` luma-gewichtet 0.30/0.59/0.11, image.rs:30-35).
`parse_color` (image.rs:39) versteht `#rgb`, `#rrggbb`, `rgb(r,g,b)`,
`white`/`black`/`none`/`transparent`. `struct Image { width, height, pixels }`
(image.rs:83-87), `blank`, `set` (image.rs:90-102).

### 3.4 `src/quantize.rs` (Eigentümer: A5)
Farbreduktion. Öffentlich:
* `enum Mode { Color, Bw }` (quantize.rs:9-14).
* `struct Options { mode, colors, alpha_threshold, bw_threshold, fg, kmeans_iterations }`
  (quantize.rs:16-23).
* `struct Quantized { palette: Vec<Rgba>, labels: Vec<i32>, width, height }`
  (quantize.rs:25-32).
* `quantize(img: &Image, opts: &Options) -> Quantized` (quantize.rs:56).
  * `Mode::Bw`: Luma-Schwelle, Tinte = `fg` oder Mittelwert der dunklen Pixel
    (quantize.rs:61-99).
  * `Mode::Color`: Histogramm (nur sichtbare Pixel, `a >= alpha_threshold`),
    Sortierung nach Häufigkeit **mit vollständigem Ordnungsschlüssel**
    (Häufigkeit, dann RGB) wegen HashMap-Iterations-Zufall
    (quantize.rs:123-134), `median_cut` + `refine` (k-Means), `dedupe`,
    Neuordnung der Palette nach absteigender Fläche (quantize.rs:187-206).
  * Ebenen sind nach absteigender Fläche sortiert, damit die Mal-Reihenfolge
    dem Original entspricht (quantize.rs:194-195).

### 3.5 `src/trace.rs` (Eigentümer: A5)
Konturverfolgung. Öffentlich:
* `type Point = (f64, f64)` (trace.rs:8).
* `trace_rings(mask, w, h, min_area) -> Vec<Vec<Point>>` (trace.rs:70) — rohe
  geschlossene Ringe inkl. Löcher, **ohne** Vereinfachung.
* `trace_mask(mask, w, h, tolerance, smooth, min_area) -> Vec<Vec<Point>>`
  (trace.rs:124) — Polygon-Backend: `simplify_closed` (DP) + optional `chaikin`.
* `trace_mask_spline(mask, w, h, &FitParams, min_area) -> Vec<Vec<Cubic>>`
  (trace.rs:154) — Spline-Backend.
* `walk_loop` (trace.rs:186) — Kantenlauf (Rechte-Hand-Regel).
* `polygon_area` (trace.rs:263), `simplify_closed`/`dp` (Douglas-Peucker,
  trace.rs:290/318), `chaikin` (trace.rs:355).
Privat: `BitSet` (trace.rs:16), `is_boundary_edge`, `step`.

### 3.6 `src/curve.rs` (Eigentümer: A5)
Spline-Fitting (siehe ADR-0003). Öffentlich:
* `struct Pt { x, y }` (curve.rs:40), `type Cubic = [Pt; 4]` (curve.rs:89).
* `struct FitParams { corner_threshold, length_threshold, max_iterations,
  splice_threshold, outset_ratio, fit_error }` (curve.rs:93-106),
  Defaults (curve.rs:108-119): 60°, 4.0, 10, 45°, 8.0, 10.0.
* `fit_ring(ring, clockwise, &FitParams) -> Vec<Cubic>` (curve.rs:815) — die 7
  Stufen (siehe §4 / ADR-0003).
* Metriken: `cubic_kink` (curve.rs:1016), `polyline_kink` (curve.rs:1025),
  `count_self_intersections` (curve.rs:1046), `flatten`, `resample_closed`.
Privat: `remove_staircase` (curve.rs:179), `limit_penalties` (curve.rs:214),
`find_corners` (curve.rs:264), `subdivide_keep_corners`/`smooth`
(curve.rs:289/359), `find_splice_points`/`splice_cuts` (curve.rs:381/424),
`generate_bezier`/`fit_cubic_rec`/`fit_cubics` (curve.rs:538/664/740),
`retract_handles` (curve.rs:769).

### 3.7 `src/svg.rs`
Serialisierung. Öffentlich:
* `enum Ring { Polygon(Vec<Point>), Cubic(Vec<Cubic>) }` (svg.rs:13-16).
* `struct Layer { color: Rgba, rings: Vec<Ring> }` (svg.rs:18-21).
* `struct Options { width, height, precision, include_size, scale, background }`
  (svg.rs:23-30).
* `render(layers, opts, title) -> String` (svg.rs:94) — schreibt
  `viewBox`, optional `width`/`height` (skaliert mit `scale`), optionalen
  Hintergrund-`<rect>` und pro Ebene ein `<path fill-rule="evenodd" ...>`.
  Koordinaten auf `precision` Stellen gerundet (svg.rs:32-46).

### 3.8 `src/pipeline.rs`
Gemeinsame Konvertierung. Öffentlich:
* `struct Geometry { rings, segments, mean_kink_deg, worst_kink_deg,
  self_crossings, excluded }` (pipeline.rs:16-25).
* `build_layers_from(labels, palette, w, h, &Config) -> Vec<Layer>`
  (pipeline.rs:31).
* `render(q, cfg, title) -> (String, Vec<Layer>)` (pipeline.rs:182),
  `render_from(labels, palette, w, h, cfg, title)` (pipeline.rs:187).
* `analyse(layers, w, h) -> Geometry` (pipeline.rs:139),
  `geometry_counts` (pipeline.rs:82), `is_canvas_border` (pipeline.rs:126).
Privat: `ring_bbox` (pipeline.rs:98).

### 3.9 `src/editor.rs` (Eigentümer: Lead — gemeinsam mit architect nur lesend)
Editiermodell. Öffentlich:
* `const NO_COMPONENT: u32 = u32::MAX` (editor.rs:17).
* `struct Component { label: i32, area: usize, bbox: Bbox }` (editor.rs:46),
  `struct Bbox { x0,y0,x1,y1 }` (editor.rs:20).
* `enum Expand { Touching, FragmentsOnly }` (editor.rs:54-60).
* `struct Editor { width, height, palette, labels, comp_of, components,
  adjacency, undo, redo, undo_limit }` (editor.rs:62-79).
* `Editor::new(&Quantized)` (editor.rs:82), `components()`, `component(id)`,
  `neighbours(id)`, `component_at(x,y)`, `components_with_label` (editor.rs:99-130).
* `grow(&self, sel, rings, mode, seed_area) -> Vec<u32>` (editor.rs:140).
* `shrink(&self, sel, rings) -> Vec<u32>` (editor.rs:182).
* `touching_closure(&self, sel) -> Vec<u32>` (editor.rs:210).
* `merge(&mut self, sel, label) -> Result<(), String>` (editor.rs:237).
* `undo()` / `redo()` (editor.rs:271/282), `can_undo`/`can_redo`.
* `render_image() -> Vec<Rgba>` (editor.rs:414).
Privat: `rebuild` (editor.rs:316), `push_undo` (editor.rs:301).

### 3.10 `src/server.rs` (Eigentümer: A2 — architect nur lesend)
Editor-Server. Öffentlich: `run(input, port, &Config) -> Result<(), String>`
(server.rs:130). Wichtigste privat gekapselte Einheiten: `struct Session`
(server.rs:30), `re_render`/`re_render_after_edit` (server.rs:58/74),
`mask_bits`/`selection_bits` (server.rs:102/119), `route` (server.rs:277),
`state_json` (server.rs:617), `base64` (server.rs:776), `parse_query`/`percent_decode`
(server.rs:709/719), `respond`/`respond_json` (server.rs:751/772).

### 3.11 `src/png/*` (Eigentümer: A5)
Code-Fassade `png::mod.rs` (png/mod.rs:12-13) re-exportiert:
* `decode_png(data: &[u8]) -> Result<Image, String>` (decoder.rs:1).
* `encode_rgba(width: usize, height: usize, pixels: &[Rgba]) -> Vec<u8>`
  (encode.rs:1) — minimaler Encoder (RGBA, Filter 0, zlib-Stored-Blöcke)
  nur für die Editor-Vorschau.
Intern: `decoder.rs` (Container/Filter/Adam7/Bit-Tiefen), `inflate.rs`
(DEFLATE/zlib RFC 1951/1950), `encode.rs`.

### 3.12 `src/web/*` (Eigentümer: A2)
Eingebettet via `include_str!` (server.rs:25-27): `index.html`, `app.js`,
`style.css`. Reine View auf den Server-Zustand — kein Build-Schritt.

---

## 4. Spline-Pipeline (7 Stufen in `curve::fit_ring`)

`fit_ring` (curve.rs:815-887) nimmt einen geschlossenen Ring (ohne
duplizierten Endpunkt) und gibt eine Kette kubischer Bézier-Kurven zurück.
Intern durchläuft es die sieben Stufen (Modul-Doc curve.rs:13-34):

| # | Stufe | Funktion | Wirkung |
|---|-------|----------|---------|
| 1 | `remove_staircase` | curve.rs:179 | Entfernt 1-px-Treppen, Bias nach `clockwise` (outward auf konvexen Bögen). |
| 2 | `limit_penalties` | curve.rs:214 | Grobe Reduktion über Dreiecksflächen-„Strafe". |
| 3 | `find_corners` | curve.rs:264 | Markiert Ecken ab `corner_threshold` (60°). |
| 4 | `subdivide_keep_corners` / `smooth` | curve.rs:289/359 | 4-Punkt-Unterteilung bis Segmentlänge `< length_threshold` (4 px), Ecken fix. |
| 5 | `find_splice_points` / `splice_cuts` | curve.rs:381/424 | Schnitte bei Vorzeichenwechsel der Krümmung / akkumuliertem `splice_threshold` (45°). |
| 6 | `fit_cubics` → `generate_bezier` + `fit_cubic_rec` | curve.rs:740/538/664 | Schneider least-squares mit Newton-Raphson, rekursiv geteilt bis `fit_error` (10 px). |
| 7 | `retract_handles` | curve.rs:769 | Kollabiert sich kreuzende Handles → entfernt Schlaufen/Cusps. |

Die drei portierungsspezifischen Fallen sind in **ADR-0003** dokumentiert und
dort mit exakten Zeilennummern belegt.

---

## 5. Zustandsmodell des Editors

Der gesamte Editor-Zustand liegt in **einem** `Mutex<Session>`
(server.rs:194), an den jeder Verbindungs-Thread einen `Arc`-Klon hält
(server.rs:198-208). Es gibt keine Keep-Alive, kein Chunked, keine Kompression:
jede Antwort ist ein `Content-Length`-Body, danach schließt die Verbindung
(server.rs:1-11, `respond` server.rs:751-770).

### 5.1 `Session` (server.rs:30-55)

| Feld | Typ | Bedeutung |
|------|-----|-----------|
| `input` | `PathBuf` | Quelldatei (für Save-Default). |
| `source` | `Image` | Originalraster — nur für Re-Quantisierung (`/api/requantize`). |
| `cfg` | `Config` | Klon der CLI-Config; vom Server mutiert, wenn Slider sich bewegen. |
| `editor` | `Editor` | Label-Karte + Komponentengraph (das eigentliche Edit-Substrat). |
| `selection` | `Vec<u32>` | Menge der ausgewählten **Komponenten-IDs**. |
| `growth` | `Vec<Vec<u32>>` | Snapshot der Auswahl *vor* jedem Wachs-Schritt (Rückscroll-Historie). |
| `seed` | `Option<u32>` | Komponente, von der die Geste startete (für „Fragments only"-Logik & Merge-Ziel). |
| `svg` | `String` | Gerendertes SVG. |
| `geometry` | `Geometry` | Statistik für die Live-Anzeige. |
| `version` | `u64` | **Jeder** Re-Render erhöht ihn (server.rs:70). |
| `raster_version` | `u64` | **Nur** bei Änderung der Label-Karte (server.rs:75). |

### 5.2 `version` vs `raster_version`

Dies ist die zentrale Trennung für die Performance der Live-Vorschau
(server.rs:49-54):

* `re_render()` (server.rs:58-71) rendert SVG neu und zählt **nur `version`**
  hoch.
* `re_render_after_edit()` (server.rs:74-77) zählt **zuerst `raster_version`**,
  dann `version` hoch — also genau dann, wenn die Pixel der Vorschau sich
  ändern (Merge, Undo, Re-Quantisierung).

Ein reiner Glättungs-Slider (`/api/params`) ruft nur `re_render` (server.rs:561):
das SVG ändert sich, das Raster **nicht**. Die Browser-Oberfläche erkennt am
`rasterVersion`-Feld, ob sie das `<img src="/api/image.png">` neu laden muss —
ohne dass bei jedem Slider-Tick ein Megabyte RGBA neu übertragen würde.

### 5.3 Auswahl & Wachstum

* Klick setzt `selection = [component_at(x,y)]`, `seed`, und **leert `growth`**
  (server.rs:396-410) — ein Klick re-verankert, alte Scroll-Historie wird
  wertlos.
* Mausrad: `wheel > 0` wächst um `rings` Nachbarschaftsschritte; `wheel < 0`
  spielt `growth` rückwärts ab (server.rs:412-463). Nur ein Schritt, der die
  Auswahl **tatsächlich** ändert, wird auf `growth` gelegt (server.rs:430-435),
  sonst fühlt sich das Rad beim Zurückdrehen „fest". `MAX_GROWTH_STEPS = 128`
  (server.rs:223).
* `shift` schaltet das Expansionsverhalten um: `Expand::FragmentsOnly` statt
  `Expand::Touching` (server.rs:421-425). Siehe §6 Erweiterungspunkt.
* Merge (`/api/merge`) schreibt das `seed`-Label (oder das übergebene `label`)
  über alle gewählten Pixel, baut den Graphen neu und **leert danach die
  Auswahl** — die alten Komponenten-IDs existieren nicht mehr (server.rs:506-510).
* Ein No-op-Merge (Region bereits in Zielfarbe) legt **keinen** Undo-Schritt an
  (editor.rs:253-258) und `clear_selection` verwirft `seed`/`growth`
  (server.rs:81-85).

### 5.4 Undo / Redo

`Editor` hält Snapshots der Label-Karte (`Vec<Vec<i32>>`, Tiefe
`undo_limit = 64`, editor.rs:93/301-307). `undo`/`redo` tauschen den
Labell-Snapshot und rufen `rebuild()` (editor.rs:271-291). Der Server leert
nach Undo/Redo die Auswahl (server.rs:516-529), weil Komponenten-IDs sich
ändern.

---

## 6. Erweiterungspunkte

1. **Neue Geometrie-Optionen** — laufen über `cli::Config` →
   `Config::fit_params()` (cli.rs:116). `curve::FitParams` ist die einzige
   Schnittstelle zum Spline-Kern; neue Schalter müssen dort landen, nicht in
   `curve.rs` verstreut.
2. **Neue Editor-Endpunkte** — Eigentümer ist A2 (`server.rs`/`src/web/*`).
   Andere Agents fragen neue Routen dort an (AGENT-PLAN §1, A2-Zeile).
3. **Wachstumssemantik** — `Expand` (editor.rs:54) ist das extensibre Vehikel
   für neue Gesten. Aktuell: `Touching` (jeder Nachbar) und `FragmentsOnly`
   (nur Flächen mit `area <= seed_area`, stoppt bei strikter Überschreitung,
   editor.rs:149-166).
4. **SVG-Ausgabe für 3D** — `svg::Options` ist der Erweiterungspunkt für
   Einheiten/`fill-rule`/Wandstärke (Eigentümer A6). Achtung: Standard ist
   aktuell `fill-rule="evenodd"` (svg.rs:137) — für 3D-Extrusion ist
   `nonzero` robuster (siehe A6 `docs/SVG-3D.md`).
5. **Presets / Config-Datei** — Eigentümer A4 (`cli.rs`, `docs/PARAMS.md`).
   `PARAMS.md` ist die einzige Quelle der Wahrheit für den UI-Katalog.

---

## 7. Explizite Nicht-Ziele

* **Kein Netzwerk, kein Upload, kein Konto, keine Credits.** Der Server bindet
  ausschließlich `127.0.0.1` (server.rs:170-172). Es gibt keinen Cloud-Solver.
* **Keine echte Bildbearbeitung** (Retusche, Filter, Ebenen-Komposition).
  Der Editor operiert nur auf der quantisierten Label-Karte; Originalpixel
  werden nie verändert.
* **Kein gekachelter/paralleler Render** der Editor-Session — ein Mutex, ein
  Client (server.rs:1-11).
* **Keine Animationen, kein Undo über die 64-Schritte hinaus** (editor.rs:93).
* **Keine `unsafe`-Blöcke** (`#![forbid(unsafe_code)]`, main.rs:6).
* **Keine Fremd-Crate** — DEFLATE, SVG, HTTP und UI sind handimplementiert.
* **Keine gemeinsame Kantenkomposition** zweier Farbflächen. An der gemeinsamen
  Kante bleibt ein ~0,7 px Saum (README §2.3 Ehrlichkeitshinweis) — bewusst
  offen, ließe sich nur durch gemeinsame Kanten-Tracing beheben.
* **SVG als reine 2D-Vektorisierung** im Batch; 3D-spezifische Ausgabe ist ein
  separater, opt-in Pfad (A6, `--target 3d`).

---

## 8. Befunde (README vs. Code)

Code ist die Wahrheit; wo README und Code abweichen, steht hier die
Korrektur.

1. **README §3.11 nennt für `server.rs` einerseits „~200 Zeilen" (Zeile 426),
   andererseits „899 Zeilen" in der Modultabelle (Zeile 264).** Der Quelltext
   umfasst ~900 Zeilen (server.rs endet bei Zeile ~900). Die „~200 Zeilen"
   sind eine Fehlinformation — vermutlich ein Copy/Paste-Rest aus einer frühen
   Skizze. Zu korrigieren in README (betrifft nur die Doku, nicht den Code).

2. **`Expand::FragmentsOnly` schließt Flächen mit `area == seed_area` ein.**
   README §6.1/§6.2 formuliert „nur Bereiche, die *kleiner* als der
   Startbereich sind". Code (editor.rs:162-166) schließt ein, wenn
   `area > limit` *nicht* zutrifft, d.h. `area <= seed_area`. Ein exakt
   gleich großes Fragment wird also mitgenommen, nicht ausgeschlossen.
   Verhalten ist harmlos (ein Fragment gleicher Größe wie der Seed ist
   dasselbe Fragment), aber der Wortlaut „kleiner" ist nicht exakt.

3. **Alle anderen im Auftrag genannten Zahlen und Behauptungen stimmen mit dem
   Code überein**, insbesondere: `conditioning < 1e-2`-Schwellwert und
   Overshoot-Cap in `generate_bezier` (curve.rs:577-609), Vertex-Emission nur
   bei Richtungswechsel (trace.rs:239-241) mit `L1 == 1`-Test in
   `remove_staircase` (curve.rs:194), `clockwise = polygon_area(&ring) > 0.0`
   (trace.rs:176), `fill-rule="evenodd"` (svg.rs:137),
   `MAX_EDITOR_COLORS = 254` (server.rs:218), und das 1-Bit-MSBit-
   `ceil(w/8)`-Base64-Maskenformat (server.rs:102-116, Test server.rs:861-882).
