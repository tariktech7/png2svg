# PARAMS.md — Maschinenlesbarer Parameterkatalog

**Eigentümer:** A4 (`settings-engineer`). **Quelle der Wahrheit:** `src/cli.rs`
(geparster `Config`-Struktur, `Default`-Impl, `parse()`), Stand Baseline `b17ad23`.

Dieses Dokument ist der **einzige** Katalog, aus dem die Oberfläche (A2) ihre
Regler rendert. Jede Zeile hier muss mit dem Code übereinstimmen. Neue oder
geänderte Flags gehören zuerst hierher, dann in `cli.rs`.

---

## 1. Kurzübersicht der Gruppen

| Gruppe | Bedeutung | Flags |
|---|---|---|
| `output` | SVG-Ausgabeform (Maße, Einheiten, Hintergrund, Genauigkeit) | `--output`, `--no-size`, `--scale`, `--precision`, `--background` |
| `quantisation` | Farbreduktion vor der Konturverfolgung | `--mode`, `--colors`, `--kmeans`, `--threshold`, `--fg`, `--alpha-threshold` |
| `geometry` | Kurven- und Polygon-Fitting | `--fit`, `--corner`, `--length`, `--splice`, `--fit-error`, `--tolerance`, `--smooth` |
| `common` | übergreifende Filter | `--min-area` |
| `misc` | Bericht/Ausgabe-Verhalten | `--report`, `--json`, `--quiet` |
| `editor` | nur beim `serve`-Unterkommando | `--port`, `--no-open`, `--open` |

---

## 2. Vollständige Tabelle (alle existierenden Parameter)

Reihenfolge = Reihenfolge der Auswertung in `cli.rs::parse()`.

| # | Langflag | Kurz | Typ | Bereich / Werte | Default | Gruppe | Wirkung |
|---|---|---|---|---|---|---|---|
| 1 | `--output` | `-o` | `PathBuf` | gültiger Pfad; nur bei **einer** Eingabe | `Eingabe + .svg` | output | Zielpfad der SVG; bei mehreren Eingaben verboten |
| 2 | `--mode` | – | `enum` | `color` \| `bw` (Aliase `colour`; `blackwhite`/`black-white`/`binary`/`mono`) | `color` | quantisation | `color` = Paletten-Tracing; `bw` = eine Tintenfarbe |
| 3 | `--colors` | – | `usize` | `2..=256` | `16` | quantisation | Palettengröße (Median Cut + k-Means) |
| 4 | `--kmeans` | – | `u32` | `0..` (`0` = aus) | `4` | quantisation | k-Means-Verfeinerungsdurchläufe |
| 5 | `--threshold` | – | `f64` | `0..255` | `128.0` | quantisation | Luminanz-Schnitt für `--mode bw` (`bw_threshold`) |
| 6 | `--fg` | – | `Option<Rgba>` | Farbe oder `auto` | `auto` (→ `None`) | quantisation | Tintenfarbe bei `bw` (`auto` = mittlere Tinte) |
| 7 | `--alpha-threshold` | – | `u8` | `0..=255` | `8` | quantisation | Alpha darunter = transparent |
| 8 | `--fit` | – | `enum` | `spline` \| `polygon` (Aliase `curve`/`bezier`/`smooth`; `poly`/`line`/`lines`) | `spline` | geometry | Kurven (Spline) oder gerade Kanten (Polygon) |
| 9 | `--corner` | – | `f64` | `0..=180` | `60.0` | geometry | Winkel ab dem eine Ecke scharf bleibt (`corner_deg`) |
| 10 | `--length` | – | `f64` | `>0` | `4.0` | geometry | Unterteilungs-Segmentlänge in px (`length_threshold`) |
| 11 | `--splice` | – | `f64` | `0..=180` | `45.0` | geometry | kumulierter Winkel, der eine neue Kurve beginnt (`splice_deg`) |
| 12 | `--fit-error` | – | `f64` | `>0` | `10.0` | geometry | max. Abweichung einer Kurve in px |
| 13 | `--tolerance` | – | `f64` | `≥0` | `1.0` | geometry | Douglas-Peucker-Toleranz — **nur `--fit polygon`** |
| 14 | `--smooth` | – | `u32` | `0..=5` | `0` | geometry | Chaikin-Glättungspässe — **nur `--fit polygon`** |
| 15 | `--min-area` | – | `f64` | `≥0` (`0` = alles behalten) | `2.0` | common | Formen kleiner als N px² verwerfen |
| 16 | `--precision` | – | `usize` | `0..=6` | `2` | output | Nachkommastellen in den Pfaddaten |
| 17 | `--background` | – | `Option<Rgba>` | Farbe oder `none`/`transparent` | `None` | output | Hintergrund-Rechteck malen (`none` = weglassen) |
| 18 | `--scale` | – | `f64` | `>0` | `1.0` | output | Skalierungsfaktor für `width`/`height` |
| 19 | `--no-size` | – | `bool` (Flag) | – | `include_size = true` | output | nur `viewBox`, keine `width`/`height` |
| 20 | `--report` | – | `bool` (Flag) | – | `false` | misc | Geometrie-Report (Ringe, Kurven, Knicke, Selbstschnitte) |
| 21 | `--json` | – | `bool` (Flag) | – | `false` | misc | maschinenlesbare Zusammenfassung auf stdout |
| 22 | `--quiet` | `-q` | `bool` (Flag) | – | `false` | misc | Pro-Datei-Ausgabe unterdrücken |
| 23 | `--port` | `-p` | `u16` | `0..65535` | `8756` | editor | Port des `serve`-Servers (**nur `serve`**) |
| 24 | `--no-open` | – | `bool` (Flag) | – | `open_browser = true` | editor | Browser nicht automatisch öffnen (**nur `serve`**) |
| 25 | `--open` | – | `bool` (Flag) | – | `open_browser = true` | editor | Browser öffnen erzwingen (**nur `serve`**) |

Hinweis: `-h/--help` und `-V/--version` werden in `parse()` behandelt, ändern
aber **keinen** Konfigurationswert (sie brechen die Verarbeitung mit
`CliError::Help`/`CliError::Version` ab). Sie gehören nicht in den
Regler-Katalog.

---

### Seit 1.13.0 dazugekommen

| Langflag | Kurz | Typ | Default | Wirkung |
|---|---|---|---|---|
| `--auto` | – | Flag | aus | sieht sich jedes Bild an und wählt Palette, Trace-Faktor, Blur und Aufräumen; alles per Hand, Preset oder Datei Gesetzte gewinnt |
| `--out-dir` | – | Pfad | – | Ergebnisse dorthin, Unterordner bleiben |
| `--recursive` | `-r` | Flag | aus | Unterordner mitnehmen |
| `--skip-existing` | – | Flag | aus | Bilder mit vorhandenem Ergebnis auslassen |
| `--jobs` | `-j` | Zahl | bis 4 | Bilder gleichzeitig |
| `--preview` | – | Pfad | – | Ergebnis zusätzlich als PNG |
| `--compare` | – | Pfad | – | Original und Ergebnis nebeneinander als PNG |

Eine Eingabe darf eine Datei, ein Ordner, ein Muster oder `-` (stdin) sein. Die
vollständige, immer aktuelle Liste ist `png2svg --help`; die Tabelle `OPTIONS` in
`src/cli.rs` speist die Vervollständigung und wird per Test gegen den Parser
geprüft.

---

## 3. Trivial parsebarer Block

Jeder Eintrag trägt exakt die Felder, die A2 zum Rendern eines Reglers braucht:
`long`, `short`, `type`, `range` (leeres Objekt = unbeschränkt), `default`,
`group`, `applies_to` (`convert` | `serve` | `both`), `aliases`, `polygon_only`,
`description`. Das folgende Fence ist gültiges JSON und kann direkt
`json.loads()`-geparst werden.

```json
{
  "schema_version": 1,
  "source": "src/cli.rs",
  "params": [
    {"long":"--output","short":"-o","type":"path","range":{"single_input_only":true},"default":null,"group":"output","applies_to":"convert","aliases":[],"polygon_only":false,"description":"Zielpfad der SVG; nur bei einer Eingabedatei erlaubt."},
    {"long":"--mode","short":"","type":"enum","range":{"values":["color","bw"]},"default":"color","group":"quantisation","applies_to":"both","aliases":["--colour"],"polygon_only":false,"description":"Farbreduktionsmodus: Palette oder einfarbige Tinte."},
    {"long":"--colors","short":"","type":"usize","range":{"min":2,"max":256},"default":16,"group":"quantisation","applies_to":"both","aliases":["--colours"],"polygon_only":false,"description":"Palettengroesse (Median Cut + k-Means)."},
    {"long":"--kmeans","short":"","type":"u32","range":{"min":0},"default":4,"group":"quantisation","applies_to":"both","aliases":[],"polygon_only":false,"description":"k-Means-Verfeinerungsdurchlaeufe; 0 deaktiviert."},
    {"long":"--threshold","short":"","type":"f64","range":{"min":0.0,"max":255.0},"default":128.0,"group":"quantisation","applies_to":"both","aliases":[],"polygon_only":false,"description":"Luminanz-Schnitt fuer --mode bw."},
    {"long":"--fg","short":"","type":"color_opt","range":{"auto":true},"default":"auto","group":"quantisation","applies_to":"both","aliases":[],"polygon_only":false,"description":"Tintenfarbe bei bw; 'auto' = mittlere Tinte (None)."},
    {"long":"--alpha-threshold","short":"","type":"u8","range":{"min":0,"max":255},"default":8,"group":"quantisation","applies_to":"both","aliases":[],"polygon_only":false,"description":"Alpha unter diesem Wert zaehlt als transparent."},
    {"long":"--fit","short":"","type":"enum","range":{"values":["spline","polygon"]},"default":"spline","group":"geometry","applies_to":"both","aliases":["--geometry"],"polygon_only":false,"description":"Kurven (Spline) oder gerade Kanten (Polygon)."},
    {"long":"--corner","short":"","type":"f64","range":{"min":0.0,"max":180.0},"default":60.0,"group":"geometry","applies_to":"both","aliases":["--corner-threshold"],"polygon_only":false,"description":"Winkel ab dem eine Ecke scharf bleibt."},
    {"long":"--length","short":"","type":"f64","range":{"min":0.0001,"max":null},"default":4.0,"group":"geometry","applies_to":"both","aliases":["--length-threshold"],"polygon_only":false,"description":"Unterteilungs-Segmentlaenge in Pixeln."},
    {"long":"--splice","short":"","type":"f64","range":{"min":0.0,"max":180.0},"default":45.0,"group":"geometry","applies_to":"both","aliases":["--splice-threshold"],"polygon_only":false,"description":"Kumulierter Winkel, der eine neue Kurve beginnt."},
    {"long":"--fit-error","short":"","type":"f64","range":{"min":0.0001,"max":null},"default":10.0,"group":"geometry","applies_to":"both","aliases":[],"polygon_only":false,"description":"Maximale Abweichung einer gefitteten Kurve in Pixeln."},
    {"long":"--tolerance","short":"","type":"f64","range":{"min":0.0,"max":null},"default":1.0,"group":"geometry","applies_to":"both","aliases":[],"polygon_only":true,"description":"Douglas-Peucker-Toleranz; nur bei --fit polygon."},
    {"long":"--smooth","short":"","type":"u32","range":{"min":0,"max":5},"default":0,"group":"geometry","applies_to":"both","aliases":[],"polygon_only":true,"description":"Chaikin-Glaettungspasse; nur bei --fit polygon."},
    {"long":"--min-area","short":"","type":"f64","range":{"min":0.0,"max":null},"default":2.0,"group":"common","applies_to":"both","aliases":[],"polygon_only":false,"description":"Formen kleiner als N Quadratpixel verwerfen; 0 behaelt alles."},
    {"long":"--precision","short":"","type":"usize","range":{"min":0,"max":6},"default":2,"group":"output","applies_to":"both","aliases":[],"polygon_only":false,"description":"Nachkommastellen in den Pfaddaten."},
    {"long":"--background","short":"","type":"color_opt","range":{"none":true},"default":null,"group":"output","applies_to":"both","aliases":["--bg"],"polygon_only":false,"description":"Hintergrund-Rechteck; 'none'/'transparent' laesst es weg."},
    {"long":"--scale","short":"","type":"f64","range":{"min":0.0001,"max":null},"default":1.0,"group":"output","applies_to":"both","aliases":[],"polygon_only":false,"description":"Skalierungsfaktor fuer width/height."},
    {"long":"--no-size","short":"","type":"bool","range":{},"default":false,"group":"output","applies_to":"both","aliases":[],"polygon_only":false,"description":"Nur viewBox, keine width/height-Attribute."},
    {"long":"--report","short":"","type":"bool","range":{},"default":false,"group":"misc","applies_to":"both","aliases":[],"polygon_only":false,"description":"Geometrie-Qualitaetsreport auf stderr/stdout."},
    {"long":"--json","short":"","type":"bool","range":{},"default":false,"group":"misc","applies_to":"both","aliases":[],"polygon_only":false,"description":"Maschinenlesbare Zusammenfassung (Array) auf stdout."},
    {"long":"--quiet","short":"-q","type":"bool","range":{},"default":false,"group":"misc","applies_to":"both","aliases":[],"polygon_only":false,"description":"Pro-Datei-Ausgabe unterdruecken."},
    {"long":"--port","short":"-p","type":"u16","range":{"min":0,"max":65535},"default":8756,"group":"editor","applies_to":"serve","aliases":[],"polygon_only":false,"description":"Port des Editor-Servers; nur beim serve-Unterkommando."},
    {"long":"--no-open","short":"","type":"bool","range":{},"default":false,"group":"editor","applies_to":"serve","aliases":[],"polygon_only":false,"description":"Browser nicht automatisch oeffnen; nur serve."},
    {"long":"--open","short":"","type":"bool","range":{},"default":false,"group":"editor","applies_to":"serve","aliases":[],"polygon_only":false,"description":"Browser oeffnen erzwingen; nur serve."}
  ]
}
```

---

## 4. Hinweise für den UI-Regler (A2)

* **`polygon_only: true`** — `--tolerance` und `--smooth` dürfen nur aktiv sein,
  wenn `--fit == polygon`. Die Oberfläche blendet sie bei `spline` aus.
* **`--min-area`** ist die einzige `common`-Option und wirkt in beiden Fits.
* **`--fg` / `--background`** sind `color_opt`: entweder ein Farbwert oder
  `auto` bzw. `none`. Ein Textfeld mit Vorschaufarbe passt.
* **`--open` / `--no-open`** sind `serve`-nur; im `convert`-Pfad nicht anzeigen.
* Der `serve`-Port ist aktuell fix `127.0.0.1` (siehe `server.rs`); die UI
  braucht keinen Host-Regler.

---

## 5. Geplante Flags (Phase B — **noch nicht** in `cli.rs`)

Vom `svg3d-engineer` festgelegt (docs/SVG-3D.md §9.1). Diese Flags existieren
zur Zeit des Katalogs **noch nicht** im Code; sie werden in Phase B über A4
eingeführt und danach in diesen Katalog (inkl. JSON-Fence, §3) übernommen. Hier
nur als Vertrag notiert, damit A2 die Regler vorbereiten und A6 sie nutzen kann.

Umbrella-Flag:

| Langflag | Typ | Werte | Default | Gruppe | Wirkung |
|---|---|---|---|---|---|
| `--target` | `enum` | `screen` \| `3d` | `screen` | `output` | Ziel-Medium; schaltet das 3D-Bündel frei |

Bündel im 3D-Ziel (`--target 3d`):

| Langflag | Typ | Bereich | Default (bei 3d) | Gruppe | Wirkung |
|---|---|---|---|---|---|
| `--width-mm` | `f64` | `>0` | – (aus `--scale`) | `output` | physikalische Zielbreite; `--scale` = mm/px |
| `--height-mm` | `f64` | `>0` | – (aus `--scale`) | `output` | physikalische Zielhöhe; `--scale` = mm/px |
| `--nozzle` | `f64` | `>0` | `0.4` | `output` | Düsengröße (mm) für die Wandstärken-Warnung |
| `--flatness` | `f64` | `≥0` | `0` (Bezier belassen) | `geometry` | optionale explizite Abflachung über `curve::flatten` |
| `--fill-rule` | `enum` | `nonzero` \| `evenodd` | `nonzero` (bei 3d) | `output` | ersetzt das bisher fest verdrahtete `evenodd` in `src/svg.rs` |

Hinweise für A2:
* `--width-mm`/`--height-mm` sind **nur bei `--target 3d`** sichtbar; sonst ausblenden.
* `--fill-rule` ist der erste Flag, der `svg.rs` verändert — Default hängt vom
  Ziel (`evenodd` bei `screen`, `nonzero` bei `3d`).
* `--scale` behält im 3D-Ziel seine Bedeutung, wird aber als **mm pro Pixel**
  interpretiert (Bestätigung durch A6).
* `--precision` sollte im 3D-Ziel eher `3..=4` sein (höhere Flatness-Genauigkeit).
