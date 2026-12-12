# SETTINGS.md — Einstellungen für den Profi-Einsatz

**Eigentümer:** A4 (`settings-engineer`). **Phase:** A (Recherche, keine
Code-Änderung). **Code-Vertrag:** `src/cli.rs` / `docs/PARAMS.md`.

Heute bietet `png2svg` ~22 Einzelflags. Professioneller Einsatz (Agentur-Workflow,
CI-Pipeline, Batch-Export, 3D-Druck) will dagegen drei Dinge:

1. **Presets** — fünf zu benennende Anwendungsfälle statt 22 Regler.
2. **Batch-/CI-Fähigkeit** — Reproduzierbarkeit, Exit-Codes, `--check`/`--dry-run`,
   maschinenlesbare Ausgabe.
3. **Projekt-Konfiguration** — eine `png2svg.toml` mit eindeutiger Priorität
   (CLI > Datei > Default) und ein `--print-config`, das den effektiv
   aufgelösten Stand zeigt.

Alle Empfehlungen unten verpacken **nur existierende** Parameter aus
`src/cli.rs` — es werden keine neuen Flags erfunden.

---

## 1. Presets (`--preset logo|icon|photo|scan|lineart`)

Begründung aus der Praxis der etablierten Tracer. Die Konkurrenz liefert
vordefinierte Bündel, keine 20-Regler-Wände:

* **vtracer** (derselbe `visioncortex`-Kern wie unser Spline-Backend) kennt
  `--preset photo|poster|bw` sowie `--colormode color|bw` und
  `--mode spline|polygon|pixel` ([visioncortex/vtracer](https://github.com/visioncortex/vtracer)).
* **Adobe Illustrator Image Trace** arbeitet fast ausschließlich über Presets
  (*Black and White Logo*, *Technical Drawing*, *Sketch Art*, *Photo*,
  *3 Colors* …) mit nachgelagerten Reglern für *Threshold*, *Paths*, *Corners*,
  *Noise* ([Adobe Help](https://helpx.adobe.com/illustrator/using/image-trace.html)).
* **Inkscape** »Trace Bitmap« bietet die Modi *Brightness cutoff*, *Color
  quantization*, *Multiple scans* mit *Colors*/*Scans*, *Speckles*, *Smooth
  corners*, *Optimize paths* — also exakt die Dimensionen, die unsere Flags
  abdecken ([Inkscape Wiki](https://wiki.inkscape.org/wiki/Potrace)).
* **potrace** (das Polygon-Backend vieler Tools) regelt das Gleiche über
  `turdsize` (≈ `--min-area`), `turnpolicy`/`alphamax` (≈ `--corner`),
  `opticurve`/`opttolerance` (≈ `--fit-error`/`--tolerance`).

Daraus folgt das Bündel-Design: jedes Preset ist ein benanntes Set der
vorhandenen Flags. Ein Preset setzt nur Defaults; jeder einzelne Flag danach
überschreibt das Preset (siehe §3 Priorität).

### 1.1 `logo` — Markenzeichen, klare Formen, wenige Farben

Logos brauchen scharfe Ecken, begrenzte Palette, saubere Außenkonturen.
Illustrator *Black and White Logo* / *3 Colors* erhöht *Corners* und senkt
*Noise*; wir tun das über `--corner` und `--min-area`.

```bash
png2svg logo.png --preset logo
# entspricht: --mode color --colors 8 --kmeans 8 --fit spline \
#             --corner 80 --splice 45 --fit-error 4 --length 3 --min-area 1 --alpha-threshold 4
```

* `--colors 8` — genug für Verläufe im Logo, klein genug für saubere Pfade.
* `--corner 80` — Quadrate, Schriftkanten und Winkel bleiben messerscharf
  (die README zeigt: bei 90° und `--corner 60` bleibt ein Quadrat exakt
  quadratisch; 80° ist noch stricter).
* `--fit-error 4` + `--length 3` — treue Kurven statt grober Näherung.
* `--min-area 1` — auch kleine Markenbestandteile (Punkte, Sterne) bleiben.
* `--kmeans 8` — sauberere Farbtrennung bei weichen Übergängen.

### 1.2 `icon` — App-/UI-Icons, klein, kontrastreich

Icons sind winzig und werden oft auf wenige Farben reduziert. vtracer-Praxis:
wenig Farben, glatte Kanten, etwas gröberes Rauschfilter.

```bash
png2svg icons/*.png --preset icon
# entspricht: --mode color --colors 4 --kmeans 4 --fit spline \
#             --corner 70 --splice 40 --fit-error 6 --length 4 --min-area 6 --alpha-threshold 16
```

* `--colors 4` — typische Icon-Palette (z. B. Vordergrund/Hintergrund/Akzent).
* `--min-area 6` — Anti-Aliasing-Säume und 1-px-Artefakte fallen weg, die Datei
  bleibt klein.
* `--alpha-threshold 16` — leichtes Halbtransparent wird sauber abgeschnitten.
* `--fit-error 6` — bei kleinen Bildern reicht eine etwas grobe Kurve.

### 1.3 `photo` — Fotos / realistische Vorlagen mit Verläufen

Fotos verlangen viele Farben und möglichst originalgetreue Kurven. vtracer
`--preset photo`/`poster` erhöht die Farbstufen und hält den Spline.

```bash
png2svg photo.png --preset photo
# entspricht: --mode color --colors 64 --kmeans 16 --fit spline \
#             --corner 45 --splice 30 --fit-error 3 --length 2.5 --min-area 2 --alpha-threshold 8
```

* `--colors 64` (+`--kmeans 16`) — Verläufe brauchen viele Stufen, sonst
  Banding. Die README warnt explizit vor Banding bei zu wenig Farben.
* `--length 2.5` + `--fit-error 3` — hohe Detailtreue für weiche Kanten.
* `--corner 45` — natürliche, nicht überkantete Übergänge.
* `--min-area 2` — Rauschen bleibt, aber winzige Speckles werden entfernt.

### 1.4 `scan` — Dokumente, Pläne, gescanntes Schwarz/Weiß

Schwarz-Weiß-Vorlagen: eine Tinte, sauberer Schwellwert, optional Polygon für
kleine Dateien. Inkscape *Brightness cutoff* + *Speckles*.

```bash
png2svg scan.png --preset scan
# entspricht: --mode bw --threshold 140 --fg auto --alpha-threshold 8 \
#             --fit polygon --tolerance 1.0 --smooth 1 --min-area 4
```

* `--mode bw --threshold 140` — klarer Schnitt für leicht vergraute Scans
  (README-Beispiel nutzt 140).
* `--fit polygon --tolerance 1.0 --smooth 1` — kleinere Datei, leicht
  geglättete Ecken; Polygon ist bei reiner S/W-Linie vertretbar.
* `--min-area 4` — Staub-/Scanflecken werden gefiltert (potrace `turdsize`).
* Alternativ mit `--fit spline`, wenn die Konturen organisch sein sollen.

### 1.5 `lineart` — Strichzeichnung, Comic, Einzellinien

Reine Tinte, möglichst originalgetreue Linie, transparenter Hintergrund.
Illustrator *Technical Drawing* / *Sketch Art*.

```bash
png2svg sketch.png --preset lineart
# entspricht: --mode bw --threshold 128 --fg auto --alpha-threshold 8 \
#             --fit spline --corner 70 --splice 30 --fit-error 2 --length 2 --min-area 2 --background none
```

* `--threshold 128` — neutraler Schnitt für gleichmäßige Striche.
* `--fit spline --fit-error 2 --length 2` — die Linie folgt dem Strich exakt,
  keine eckigen Sprünge.
* `--corner 70` — scharfe Winkel in der Zeichnung bleiben erhalten.
* `--background none` — transparenter Hintergrund, damit die Linie auf
  beliebigem Grund liegt.

### 1.6 Zusammenfassung der Preset-Bündel

| Preset | mode | colors | kmeans | corner | fit-error | length | min-area | fit | Besonderheit |
|---|---|---:|---:|---:|---:|---:|---:|---|---|
| `logo` | color | 8 | 8 | 80 | 4 | 3 | 1 | spline | scharfe Ecken, wenig Rauschfilter |
| `icon` | color | 4 | 4 | 70 | 6 | 4 | 6 | spline | kleine Palette, Rauschfilter hoch |
| `photo` | color | 64 | 16 | 45 | 3 | 2.5 | 2 | spline | viele Farben, hohe Treue |
| `scan` | bw | – | – | – | – | – | 4 | polygon | Schwell 140, Staubfilter |
| `lineart` | bw | – | – | 70 | 2 | 2 | 2 | spline | transparent, exakte Linie |

---

## 2. Batch- und CI-Betrieb

Professioneller Einsatz läuft oft als Stapelverarbeitung in einem Build oder
einer Pipeline. `png2svg` verarbeitet heute schon mehrere Dateien pro Aufruf
(`png2svg icons/*.png --json`) und ist deterministisch (README §7.1: fünf Läufe
liefern byte-identische SVGs). Darauf baut die CI-Fähigkeit:

* **Exit-Codes** — `0` bei Erfolg aller Dateien, `1` sobald eine Datei
  fehlschlägt (schon heute in `main.rs`). CI bricht also zuverlässig ab.
* **`--json`** — liefert ein Array pro Datei (Ringe, Kurven, Knicke,
  Selbstschnitte). Eine Pipeline kann die Zahlen auf Schwellwerte prüfen, statt
  Text zu parsen.
* **`--quiet`** — unterdrückt Pro-Datei-Text; nur das JSON/Ergebnis bleibt.

Empfehlung für CI: immer `--json --quiet` plus eine nachgelagerte
Schwellwertprüfung (z. B. `self-crossings == 0`, `worst_kink < 15`).

### 2.1 `--check` (neu, Phase B)

Läuft die Konvertierung **nicht** bis zum Schreiben, sondern prüft nur, ob das
Ergebnis die Qualitätsvorgaben erfüllt, und meldet das als Exit-Code:

* Exit `0` — alle Dateien erfüllen die Vorgaben.
* Exit `2` — mindestens eine Datei verletzt eine Vorgabe (ohne dass ein
  Konvertierungsfehler vorlag).

```bash
png2svg assets/*.png --preset logo --check --json
# schreibt keine SVG, prueft nur; nuetzlich als Pre-Commit-Hook.
```

Das trennt »ist das Vektor sauber?« von »ist das Bild kaputt?« (Exit 1).

### 2.2 `--dry-run` (neu, Phase B)

Gibt aus, **was** konvertiert würde, ohne zu rechnen oder zu schreiben:
Liste der Eingaben, abgeleiteter Ausgabepfad pro Datei, aufgelöstes Preset und
die effektiven Parameter. Ideal für Pipeline-Protokolle und zum Debuggen von
`png2svg.toml`.

```bash
png2svg . --dry-run --preset icon
# druckt pro Datei: input -> output, preset=icon, mode=color colors=4 ...
```

---

## 3. Konfigurationsdatei `png2svg.toml`

Ein Projekt soll seine Einstellungen behalten, ohne das Kommando zu
wiederholen. `png2svg.toml` im Arbeitsverzeichnis (oder via `--config pfad`)
lädt Defaults, die der CLI unterlegen sind.

### 3.1 Priorität (Präzedenz)

```
CLI-Flag  >  png2svg.toml  >  eingebauter Default
```

Jeder gesetzte CLI-Flag überschreibt die Datei; jeder Datei-Wert überschreibt
den eingebauten Default. Ein Preset ist dabei nur ein *Satz* von Datei-ähnlichen
Defaults — danach gesetzte Einzelflags gewinnen. Reihenfolge beim Parsen:
`Default` → (optional `--preset`) → `png2svg.toml` → CLI-Flags.

### 3.2 Beispiel `png2svg.toml`

Schlüssel sind die Langflags ohne führende `--`; Bool-Flags als `true`/`false`.

```toml
# png2svg.toml — Projekt-Einstellungen fuer ein Icon-Set
preset   = "icon"        # Basis-Buendel
mode     = "color"
colors   = 4
fit      = "spline"
corner   = 70
min_area = 6
alpha_threshold = 16
precision = 3
report   = true

[output]
background = "none"      # transparenter Hintergrund
```

CLI danach: `png2svg icons/ --colors 6` → `colors=6` schlägt die Datei.
`png2svg logo.png --preset logo` → Preset `logo` überschreibt die Datei
komplett, danach keine Einzelflags aus der Datei wirksam für `logo`-Felder.

### 3.3 Welche Felder die Datei tragen darf

Alle Felder aus `docs/PARAMS.md` außer `serve`-nur (`--port`, `--open`,
`--no-open`) und den Pfad-Flags, die ohnehin von der CLI kommen (`output`,
`inputs`). Gruppen: `quantisation`, `geometry`, `common`, `output`, `misc`,
sowie eine `[output]`-Sektion für `--background`/`--scale`/`--precision`/
`--no-size`.

---

## 4. `--print-config`

Gibt die **vollständig aufgelöste** Konfiguration aus — nachdem Preset, Datei
und CLI zusammengeführt wurden. Damit sieht man exakt, mit welchen Werten
gerechnet wird (Reproduzierbarkeit, Debugging, Pipeline-Dokumentation).

```bash
png2svg logo.png --preset logo --corner 90 --print-config
```

Ausgabe (geplant, Phase B) als TOML oder `--json`:

```toml
command        = "convert"
mode           = "color"
colors         = 8
kmeans         = 8
fit            = "spline"
corner         = 90      # CLI ueberschreibt Preset (80)
splice         = 45
fit_error      = 4
length         = 3
min_area       = 1
alpha_threshold = 4
precision      = 2
scale          = 1.0
background     = null
include_size   = true
json           = false
report         = false
# Quelle je Feld: preset | file | cli | default
```

`--print-config` schreibt **nichts** und beendet mit Exit `0` — es ist reines
Inspektionswerkzeug, genau wie `--dry-run`.

---

## 5. Reproduzierbarkeit (zusammenfassend)

* Das Programm ist **deterministisch** (README §7.1, §7.4: HashMap-Reihenfolge
  wurde fixiert). Gleiche Eingabe + gleiche Flags = byte-identische SVG.
* Damit ist `png2svg.toml` + `--preset` + `--print-config` ein vollständiges,
  versionierbares Rezept: eingecheckte `.toml` + `--print-config`-Ausgabe im
  Pipeline-Log = exakt reproduzierbarer Vektorisierungslauf.
* `--check` macht die Qualität gate-fähig (Exit 2 = Vektor unsauber, aber Bild
  lesbar), `--dry-run` macht den Lauf vorab transparent.

---

## 6. Offene Punkte / Abhängigkeiten

* **`docs/INTERFACES.md` (A1)** liegt zum Zeitpunkt dieser Recherche **noch
  nicht** vor. Dieses Dokument stützt sich deshalb auf den echten Code
  (`src/cli.rs`), der als Vertrag gilt. Sobald `INTERFACES.md` existiert, wird
  `PARAMS.md` dagegen abgeglichen.
* Neue Flags aus Phase B (`--preset`, `--config`, `--check`, `--dry-run`,
  `--print-config`) werden **zuerst** in `PARAMS.md` eingetragen, damit A2 die
  Regler ohne Code-Duplizierung rendern kann.
* 3D-relevante Flags (`--fit`, `--precision`, `--min-area`, `--scale`,
  `--background`, `--no-size`) werden an A6 weitergereicht — sie bestimmen, ob
  eine SVG für Extrusion/Slicing tauglich ist (geschlossene Konturen,
  `fill-rule`, mm-Einheiten). Siehe Nachricht an `svg3d-engineer`.
