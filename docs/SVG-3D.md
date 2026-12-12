# SVG für 3D-Druck und 3D-Modellierung

**Autor:** A6 (`svg3d-engineer`)
**Status:** Phase B — implementiert in `src/threed.rs` + `src/svg.rs` + Flag-Block
in `src/cli.rs`. Die Pipeline-Anbindung (`pipeline.rs`, `main.rs`) ist beim Lead
aufgehängt — siehe §11.
**Quelle:** `src/svg.rs`, `src/pipeline.rs`, `src/trace.rs`, `src/curve.rs`, W3C SVG 1.1, MDN, Prusa Knowledge Base, Praxisberichte (Blender-SVG-Import, Inkscape-Extrusion).

---

## 0. Ausgangslage im Projekt

`png2svg` schreibt heute ein SVG mit genau **einem `<path>` pro Farbebene**.
Aus `src/svg.rs`:

* `viewBox="0 0 W H"` in **Bildpixeln**, keine physische Einheit (`svg.rs:103`).
* `width`/`height` = `W*scale`, `H*scale` als **nackte Zahlen ohne Einheit**
  (`svg.rs:108`–`113`) — also implizit px, nicht mm.
* `fill-rule="evenodd"` (`svg.rs:137`).
* Jeder Ring wird mit `Z` geschlossen (`svg.rs:73`, `svg.rs:90`).

Aus `src/trace.rs`: Der Kantenlauf (`walk_loop`, `trace.rs:186`) bevorzugt
Rechtskurven, weshalb **jeder** Ring — Außenkontur wie Loch — **gleichsinnig**
umlaufen wird und die Schuhband-Fläche (`polygon_area`, `trace.rs:263`)
daraufhin immer **positiv** ist (`trace.rs:169`–`176`). Das ist mit `evenodd`
korrekt (Löcher entstehen durch Parität, nicht durch Windungsrichtung). Für
`nonzero` ist das ein Problem — siehe §2.

**Die drei Kanäle, über die eine solche SVG in 3D kommt:**

1. **Blender** — `Datei ▸ Importieren ▸ SVG` → Kurvenobjekt → *Extrude* →
   *Convert to Mesh* → Export STL/glTF → Slicer.
2. **Inkscape** — Pfad nach DXF/PDF; oder *Extensions ▸ Generate 3D …*; oder
   als STL-Quelle für Blender.
3. **Slicer** (Bambu Studio, PrusaSlicer, OrcaSlicer) importieren **keine**
   SVG direkt. Sie nehmen STL/OBJ/3MF/STEP/AMF. Die SVG ist also immer
   Zwischenformat vor dem Extrudieren, nie das Druckobjekt selbst. Die
   „self-intersecting“-Fehler tauchen deshalb **am Mesh nach der Extrusion**
   auf, nicht an der SVG.

---

## 1. Einheiten: mm vs. px, `viewBox` und die 96-dpi-Annahme

### Problem
Eine in `png2svg` erzeugte Datei hat keine physische Größe. `width`/`height`
sind nackte px-Zahlen, die `viewBox` ist rein zahlenmäßig. Wird so eine Datei in
Blender importiert, kommt sie oft **1000× zu groß** (oder zu klein) heraus, und
im Slicer ist die Extrusionshöhe sinnlos, weil niemand weiß, wie groß 100 px
sein sollen.

### Ursache
* **Keine Einheiten im Dokument.** Ohne Einheiten-Suffix ist ein Wert in SVG ein
  *user unit*, und ein user unit ohne weiteres ist per Spezifikation ein **px**
  (`coords.html`, SVG 1.1 §7.11). Ein px ist nach CSS **1/96 inch** — der
  „reference pixel“.
* **Die 96-dpi-Kette.** `1 in = 96 px = 25,4 mm`, also:
  * `1 px = 0,264583 mm`
  * `1 mm = 3,779528 px`
  * `1 cm = 37,795276 px`
* **Blenders Meterszene.** Blenders Szeneneinheit ist standardmäßig **Meter**.
  Der SVG-Importer (`io_curve_svg`) liest die `viewBox`-User-Units 1:1 in
  Blender-Einheiten und wendet die CSS-96-dpi-Umrechnung **nicht** an. Eine
  SVG mit `width="1000"` (gemeint: 1000 px) wird also zu **1000 m** —
  genau der berüchtigte „1000× zu groß“-Import. Ein Logo, das der Autor als
  ~10 cm dachte, landet bei 1000 m.
* **Fehlende `width`/`height`.** Eine reine `viewBox` (unser `--no-size`) hat
  **keine intrinsische Größe**; der Slicer/Blender rät oder nimmt 1 user unit =
  1 Einheit, was die Skala undefiniert lässt.

### Lösung
* Die Datei **muss** eine echte physische Größe tragen:
  `width="Wmm" height="Hmm"` (Einheit explizit!). Blender wandelt mm→m
  (÷1000) und skaliert damit korrekt; ein Slicer, der das STL später bekommt,
  arbeitet in mm weiter.
* Die `viewBox` bleibt in **Nutzer-Einheiten** (`0 0 W H`), und `width`/`height`
  geben das physikalische Äquivalent an. Beispiel für ein 512-px-Bild, das als
  50 mm breit gedruckt werden soll (`scale = 50/512 ≈ 0,09766`):

  ```svg
  <svg xmlns="http://www.w3.org/2000/svg"
       viewBox="0 0 512 512"
       width="50mm" height="50mm">
  ```
* `png2svg` sollte `--scale` im 3D-Ziel so interpretieren, dass es
  **mm pro Pixel** bedeutet (Vorschlag von A4: `scale = Ziel-mm / Bildbreite-px`).
  Damit ist `width = W*scale mm`.

**Quellen:** W3C SVG 1.1 §7.11 *Units* (`www.w3.org/TR/SVG11/coords.html`);
MDN `fill-rule`/Längen; Prusa Knowledge Base *Layers and perimeters*;
Community-Berichte zum Blender-SVG-Import („scale 0.001“ / „1000× too big“).

---

## 2. Füllregel: `nonzero` vs. `evenodd`

### Problem
Mit `evenodd` (heute Standard in `svg.rs`) verschwinden Löcher, sobald man die
Pfadkonturen in Blender extrudiert und in ein Mesh wandelt — oder sie werden
inkonsistent gefüllt. `evenodd` ist zudem empfindlich gegenüber
**doppelt durchlaufenen** (degenierten) Teilpfaden.

### Ursache
* `evenodd` zählt nur die **Anzahl** der Schnitte eines Strahls mit dem Pfad
  (ungerade = innen). Die Windungsrichtung ist egal. Deshalb funktioniert unser
  gleichsinnig umlaufender Tracer heute — aber `evenodd` ist genau dann
  fehlerhaft, wenn sich zwei Teilpfade überlappen oder ein Pfad sich selbst
  schneidet (dann klafft ein Loch mitten im Material).
* `nonzero` (SVG-Default, MDN) addiert +1/−1 je nach Durchlaufsinn. Ein Punkt
  ist **nur dann außerhalb**, wenn die Summe **0** ist. Ein Loch entsteht also
  dadurch, dass sein Ring **entgegengesetzt** zur Außenkontur läuft.
* Unser Tracer läuft **alle** Ringe gleichsinnig (`trace.rs:169`–`176`). Unter
  `nonzero` würden Löcher also **nicht** als Löcher erkannt — sie füllten das
  Loch zu.

### Lösung
* `fill-rule="nonzero"` setzen **und** die Ringorientierung korrigieren: alle
  Außenringe gleichsinnig, alle Löcher **umgekehrt**.
* Loch-Erkennung: Ein Ring ist ein Loch, wenn sein Zentrum innerhalb eines
  anderen Rings derselben Ebene liegt (Punkt-in-Polygon-Test). Der heutige
  `Layer` in `svg.rs` trennt Außen/Hohl nicht — das muss `threed.rs` beim
  Schreiben klassifizieren und ggf. umdrehen (Ring spiegelt/umkehren = Punkte
  rückwärts, bei `Cubic` die Kontrollpunkte pro Kurve tauschen).
* Vorteil: `nonzero` verzeiht überlappende Nachbarflächen weitgehend und ist
  das, was Blenders Kurven→Mesh-Wandler und Inkscape erwarten.

**Quelle:** MDN `fill-rule` (`developer.mozilla.org/en-US/docs/Web/SVG/Attribute/fill-rule`)
— exakte Beschreibung von `nonzero` (Ray-Crossing mit Vorzeichen) und `evenodd`.

---

## 3. Geschlossene Konturen vs. offene Pfade

### Problem
In Blender bleibt ein offener Pfad eine **offene Kurve**; *Extrude* erzeugt ein
offenes Band ohne Deckflächen → kein watertight Mesh → Slicer meldet
„non-manifold“ / offene Kanten. Im Slicer führt das zu undichten Wänden.

### Ursache
* Ein Pfad ohne schließendes `Z` (oder dessen Endpunkt ≠ Startpunkt) ist offen.
* Unser Tracer liefert prinzipiell immer geschlossene Schleifen (jede Kante
  wird genau einmal begangen, `trace.rs:205`–`254`). Offenheit entsteht erst
  durch: Abbruch in `walk_loop` bei `max_steps` (`trace.rs:251`),
  `min_area`-Filterung, oder nachträgliches Einkürzen/Korrigieren.

### Lösung
* **Erkennung:** Ein Ring ist offen, wenn nach dem Serialisieren der erste und
  letzte Stützpunkt nicht übereinstimmen (bei `Cubic`: Endpunkt der letzten
  Kurve ≠ Startpunkt der ersten). `threed.rs` prüft das explicit.
* **Maßnahme:** Offene Pfade entweder schließen (Start == Ende erzwingen) oder
  als **Warnung** ausgeben, niemals stillschweigend extrudieren.
* Bei `max_steps`-Abbruch (`trace.rs:251`) sollte der Tracer im 3D-Modus eher
  die Schleife korrigiert schließen als einen offenen Restpfad zu lassen —
  Koordination mit A5 (`converter-engineer`).

---

## 4. Selbstschnitte und doppelte Knoten

### Problem
Eine Kurve, die sich selbst schneidet, erzeugt nach dem Extrudieren
**selbstüberschneidende Flächen** (self-intersecting). PrusaSlicer/Bambu Studio
melden das am Mesh als *„self-intersecting“* und können die Wand nicht sauber
erzeugen; ClipperLib (Boolsche Schnitte im Slicer) kann mit solchen Polygonen
crashn oder falsche Perimeter legen. Doppelte (übereinanderliegende) Knoten
machen degenerate Kanten → Mesh-Löcher.

### Ursache
* Das Spline-Fitting kann bei ungünstigen Tangenten überschießen; dagegen gibt
  es `retract_handles` (`curve.rs`) und die Messkennzahl
  `curve::count_self_intersections` (`curve.rs:1046`), die das heute schon
  zählt. Der Report (`pipeline.rs:161`) meldet sie, aber **bricht nicht**.
* Doppelte Knoten entstehen v. a. bei `dedupe_consecutive` (`trace.rs:277`) —
  die ist vorhanden, kann aber bei sehr feinem `--length` oder Chaikin
  (`trace.rs:355`) wieder Punkte verdoppeln.

### Lösung
* `threed.rs` ruft `curve::count_self_intersections` (bzw. eine
  Polygon-Variante) pro Ring auf und **warnt** ab einem Schwellwert; bei
  `--target 3d` sollte ein Selbstschnitt als **Blocker** gelten.
* Doppelte Knoten: expliziter Deduplikat-Test im 3D-Pfad (Abstand < ε zwischen
  aufeinanderfolgenden Punkten).
* Koordination mit A5: Geometriefehler, die 3D konkret brechen, sind
  **offene Pfade, Selbstschnitte und falsche Windung** — die höchste
  Rückmeldung an A5.

---

## 5. Mindestwandstärke (0,4-mm-Düse)

### Problem
Eine Wand dünner als die Düsenlinienbreite wird vom Slicer nicht (mehr)
geschlossen gedruckt: es bleiben **Lücken in dünnen Wänden**, oder die Wand
wird stillschweigend weggelassen. Bei einer 0,4-mm-Düse ist die typische
Linienbreite ~0,4–0,45 mm.

### Ursache
* PrusaSlicer (Knowledge Base *Layers and perimeters*): „walls thinner than a
  single perimeter extrusion width will likely still be ignored.“ Die
  empfohlene dünne Wandstärke liegt bei ~0,86 mm für 2 Perimeter bei 0,2 mm
  Layerhöhe (wegen Überlappung, nicht `2 × 0,45`). *Detect thin walls* fängt
  manche einzelne Perimeter auf, aber nicht unter der Linienbreite.
* Unser Vektorisierer kann feine Stege erzeugen, die im Bild nur 1–2 px breit
  sind — bei `scale = 0,09766 mm/px` (§1) wären das 0,1–0,2 mm, also **unter**
  der Düsengröße.

### Lösung
* `threed.rs` berechnet pro Ring **Wandstärke** = kleinste lokale
  Innen-Außen-Distanz (oder, einfacher, der kleinste Abstand zweier
  Nachbarringe / die kleinste Breite eines Stegs) in mm und **warnt**, wenn sie
  unter `nozzle_mm` (Default 0,4) liegt.
* Heuristik ohne teure Geometrie: minimale Höhe/Breite einer Farbfläche im
  Raster (aus `min_area`/`bbox`) × `scale` als untere Schranke; präziser über
  den tatsächlichen Pfadabstand.
* `--min-area` (A4: Potrace-`turdsize`-Analogon) im 3D-Ziel eher höher setzen,
  um winzige Fragmente zu verwerfen, die ohnehin nicht druckbar sind.

**Quelle:** Prusa Knowledge Base *Layers and perimeters*
(`help.prusa3d.com/article/layers-and-perimeters_1748`) — Abschnitt
*Detect thin walls* / *Recommended thin wall thickness*.

---

## 6. Kurvengenauigkeit / Abflachung (Flatness)

### Problem
Ein Slicer arbeitet mit Polygonen; Bézierkurven werden intern **abgeflacht**.
Ist die Abflachung zu grob, wird eine runde Form facettiert; ist sie zu fein,
explodiert die Mesh-Größe und die Selbstschnitt-Gefahr wächst.

### Ursache
* Die SVG selbst speichert `C`-Segmente; wie grob der Slicer/Blender sie
  trianguliert, steht nicht in der SVG. Blenders Kurve→Mesh nutzt eine eigene
  Auflösung; Inkscape wie oben.
* In `png2svg` ist die einzige „Genauigkeit“ `--precision` (Nachkommastellen,
  Default 2) — das ist die Koordinatengenauigkeit, **nicht** die Krümmung.
  A4 merkt zu Recht: `--precision` ist die *implizite* Flatness.

### Lösung
* Für 3D `--precision` eher **3–4** (statt 2), damit Rundungen beim späteren
  Abflachen nicht durch Koordinatenquantisierung eckig werden.
* `threed.rs` kann optional eine **explizite Flatness-Toleranz** anbieten, die
  vor dem Schreiben die Bézierketten mit `curve::flatten` (`curve.rs:934`) auf
  eine Zielsegmentlänge abflacht und als Polygon ausgibt — falls ein Slicer
  die `C`-Segmente schlecht handhabt. Standard: Bézier belassen, nur
  `precision` anheben.

---

## 7. Mehrfarbigkeit / Multimaterial (Bambu AMS)

### Problem
Ein mehrfarbiger Druck auf Bambu Lab (AMS) braucht **getrennte, nicht
überlappende Objekte**, denen der Slicer unterschiedliche Filamentslots
zuweist. Eine einzelne SVG mit allen Farben in einem Pfad lässt sich nicht
sauber nach Farbe trennen.

### Ursache
* Unser `svg.rs` schreibt **einen `<path>` pro Farbebene** — das ist hier ein
  **Vorteil**: jede Farbe ist bereits ein eigener Pfad. Ein Slicer/Blender kann
  jeden Pfad als eigenes Objekt extrudieren und mit einem AMS-Slot verknüpfen.
* Gefahr: Überlappungen zwischen Farbflächen (der bekannte 1-px-Saum aus
  `README.md` §2.3) erzeugen nach dem Extrudieren überlappende Meshes →
  „overlapping“ im Slicer.

### Lösung
* Beim 3D-Ziel **einen Pfad pro Farbe beibehalten**, idealerweise sogar einen
  Pfad pro **zusammenhängender Komponente**, damit der Slicer sauber zuordnen
  kann.
* Überlappungen minimieren (siehe README-Ehrlichkeitshinweis); `threed.rs`
  kann eine Warnung geben, wenn zwei Farbpfade sich schneiden.
* Hintergrund (`--background`) als opake Rückwand für druckbare Hohlkörper
  nutzbar — aber: ein Hohlkörper braucht dann trotzdem eine Wandstärke ≥
  Düse (§5).

---

## 8. Bekannte Fehlerbilder aus Foren/Issues

| Fehlerbild | Wo | Ursache im SVG | Beleg |
|---|---|---|---|
| Import **1000× zu groß** | Blender SVG-Import | keine Einheiten, Meterszene, keine 96-dpi-Umr. | Community-Berichte (Blender-Artists, StackExchange): „svg imported 1000x too big“, Fix „scale 0.001“ oder `width="…mm"` |
| **Löcher verschwinden / falsch gefüllt** | Blender Extrude→Mesh, Inkscape | `evenodd` + gleiche Windung, oder `evenodd` bei Selbstschnitt | MDN `fill-rule`; Praxis: nach Mesh-Wandlung klaffen Löcher |
| **„self-intersecting“** | PrusaSlicer/Bambu Studio (am Mesh) | Selbstschneidende Bézier nach Extrusion | Prusa KB *FAQ*; ClipperLib-Assert bei Self-intersecting Polygon |
| **Lücken in dünnen Wänden** | PrusaSlicer/Bambu Studio | Wand < Linienbreite (~0,4 mm) | Prusa KB *Layers and perimeters*, *Detect thin walls* |
| **Offene Kanten / non-manifold** | Slicer nach Extrusion | offener Pfad (kein `Z`) | Prusa KB *Modellreparatur*; Inkscape-Extrusion-Workflows |
| **Farben weg / eine Farbe** | Blender Import | SVG-Farben teils nicht übernommen; AMS braucht getrennte Objekte | Blender-Manual SVG-Import; Bambu AMS-Workflow |

---

## 9. Konkreter Plan für `--target 3d` (Phase B)

Ziel: `png2svg logo.png --target 3d` schreibt eine Datei, die sich in Blender
importieren und extrudieren **und** in Bambu Studio ohne Reparatur slicen
lässt.

### 9.1 Neue CLI-Oberfläche (über A4, `PARAMS.md`)

**Status: implementiert** (Phase B) — Flags, Typen und Defaults exakt nach
`docs/PARAMS.md` §5; Ablage in einem abgegrenzten Block in `src/cli.rs`
(Eigentümerin des Rests: A4). Details und Zeilenumfang in §11.1. Vorgeschlagene
neue/erweiterten Flags:

| Flag | Typ | Wirkung | Default |
|---|---|---|---|
| `--target` | `screen\|3d` | schaltet mm-Ausgabe + Prüfungen ein | `screen` |
| `--width-mm` / `--height-mm` | f64 | physikalische Zielgröße; `--scale` wird zu mm/px | — |
| `--nozzle` | f64 (mm) | Düsengröße für Wandstärken-Warnung | `0.4` |
| `--flatness` | f64 (px) | optionale explizite Abflachung (`curve::flatten`) | `0` = Bézier |
| `--fill-rule` | `nonzero\|evenodd` | von `evenodd` auf `nonzero` umstellbar | `nonzero` bei 3d |

`--scale` behält seine Bedeutung, wird aber im 3D-Ziel als **mm pro Pixel**
interpretiert (A4-Vorschlag).

### 9.2 `src/svg.rs` — was sich ändert
* `Options` (`svg.rs:23`) erweitern um:
  * `units: LengthUnit` (`Px` | `Mm`), Default `Px`.
  * `fill_rule: FillRule` (`Nonzero` | `EvenOdd`), Default `Nonzero` bei 3d.
  * `nozzle_mm: f64`, `flatness: f64`, `target_3d: bool`.
* `render()` (`svg.rs:94`): statt nackter Zahlen `width="Wmm" height="Hmm"`
  schreiben, wenn `units == Mm`; das `fill-rule`-Attribut aus der Option
  (`svg.rs:137`) statt fest `evenodd`.
* `polygon_path` / `cubic_path` (`svg.rs:61`, `svg.rs:76`): sicherstellen, dass
  jedes `d` mit `Z` endet (bereits so) **und** optional eine
  Orientierungsnormalisierung anwenden (Reihenfolge der Punkte umdrehen, bei
  `Cubic` die Kontrollpunkte spiegeln), wenn ein Ring als Loch erkannt wurde.
* Ggf. `polygon_path`/`cubic_path` um einen Parameter `reverse: bool` ergänzen.

### 9.3 Neue Datei `src/threed.rs` (A6)
Gestalt (Skizze):

```rust
pub struct Target3dOptions {
    pub units: LengthUnit,        // Mm
    pub scale_mm_per_px: f64,     // aus --width-mm / bildbreite
    pub nozzle_mm: f64,           // Wandstärken-Warnung
    pub flatness: f64,            // 0 = Bézier belassen
    pub fill_rule: FillRule,      // Nonzero
}

// Klassifiziert Ringe einer Ebene in Außen/Hohl (Punkt-in-Polygon)
pub fn classify_holes(layer: &Layer) -> Vec<bool>; // true = Loch

// Dreht Löcher um, damit nonzero sauber aushöhlt
pub fn orient_for_nonzero(layers: &mut [Layer]);

// Offene Pfade erkennen (erster != letzter Stützpunkt)
pub fn find_open_paths(layers: &[Layer]) -> Vec<PathDefect>;

// Selbstschnitte (nutzt curve::count_self_intersections / Polygon-Variante)
pub fn find_self_intersections(layers: &[Layer]) -> Vec<PathDefect>;

// Wandstärke in mm, Warnung unter nozzle_mm
pub fn wall_thickness_warnings(layers: &[Layer], mm_per_px: f64) -> Vec<WallWarn>;

// Optional: Bézier -> Polygon mit curve::flatten
pub fn flatten_layers(layers: &[Layer], flatness: f64) -> Vec<Layer>;

// Fasst alles: validiert und baut die SVG-Optionen für svg::render
pub fn prepare(layers: &mut [Layer], o: &Target3dOptions) -> ThreedReport;
```

`ThreedReport` (für `--report`/`--json`) enthält: offene Pfade, Selbstschnitte,
kleinste Wandstärke je Ring, Anzahl umgedrehter Löcher.

### 9.4 Einbindung
`pipeline::render` (`pipeline.rs:187`) baut heute `SvgOptions` ohne
3D-Felder. In Phase B: wenn `cfg.target == 3d`, `threed::prepare` vor
`svg::render` aufrufen und die erweiterte `Options` übergeben. `main.rs`
(`print_quality_report`, `main.rs:91`) um die 3D-Warnungen ergänzen.

### 9.5 Verifikation (mit A3)
* Eine mit `--target 3d` erzeugte Datei in Blender importieren → Extrude →
  Mesh → STL; Screenshot als Beleg (`docs/qa/`).
* In Bambu Studio importieren; prüfen: keine „self-intersecting“-Meldung,
  Maß = `width-mm`. Screenshot als Beleg.
* Automatisierte Checks (`find_open_paths`, `find_self_intersections`,
  `wall_thickness_warnings`) laufen im `--report`/`--json` schon **vor** dem
  Druck und blockieren bei Defekten.

---

## 10. Wichtigste Rückmeldungen an andere Agents

* **An A5 (`converter-engineer`):** Die Geometriefehler, die 3D konkret brechen,
  sind **(1) offene Pfade** (kein `Z`/Ende≠Start, v. a. bei `max_steps`-
  Abbruch `trace.rs:251`), **(2) Selbstschnitte** (vorhandene Messung
  `curve::count_self_intersections` reicht als Erkennung), **(3) falsche
  Windung** (alle Ringe gleichsinnig → `nonzero` braucht umgedrehte Löcher).
  `evenodd` verdeckt (2) und (3) im Bild, bricht aber im Mesh.
* **An A4 (`settings-engineer`):** Neuer Flag-Vorschlag `--target
  {screen,3d}` (+ `--width-mm`, `--nozzle`, `--flatness`, `--fill-rule`),
  einzutragen in `PARAMS.md`. Bestätigung, dass `--scale` im 3D-Ziel mm/px
  meint.
* **An A3 (`qa-verifier`):** Beleg-Screenshots aus Blender/Bambu Studio liefert
  A6 in Phase B; bis dahin gilt die geometrische Vorschau (Overlay) als
  Stellvertreter.

---

## 11. Status nach Phase B — welche Befunde sind geschlossen

Alle Zahlen aus `CARGO_TARGET_DIR=target/a6 cargo test --release`
(**70 passed, 0 failed**; davon 17 neue `threed::tests` + 2 neue `svg::tests`)
und `bash tools/verify_all.sh` (**ALL VERIFICATIONS PASSED**, 15/15 — der
Screen-Pfad ist byte-identisch geblieben; `svg::render` ist nun ein dünner
Wrapper um `render_styled(.., None, ..)`, und der `None`-Zweig ist wörtlich
der alte Code).

| § | Befund | Status | Beleg |
|---|---|---|---|
| 1 | Einheiten: keine physische Größe, „1000× zu groß" in Blender | **geschlossen** | `--target 3d` schreibt `width`/`height` in **mm**, die `viewBox` bleibt in Bildpixeln. Umrechnung: `1 mm = 96/25.4 px = 3.7795275590551185 px`, `1 px = 25.4/96 mm = 0.264583 mm` (`threed::PX_PER_MM`/`MM_PER_PX`). Tests: `mm_px_constants_are_exact` (u. a. `mm_to_px(1) − 3.7795 < 5e-5`, `px_to_mm(96) = 25.4`, Round-Trip exakt), `width_mm_derives_viewbox_scaled_size` (100-px-Bild, `--width-mm 20` ⇒ 0.2 mm/px, Ausgabe enthält `viewBox="0 0 100 50"`, `width="20mm" height="10mm"`). `--width-mm`/`--height-mm`/`--scale` werden in `resolve_mm_per_px` aufgelöst; Aspect-Widerspruch beider mm-Flags wird abgewiesen (`both_mm_flags_must_match_image_aspect`). |
| 2 | Füllregel: `evenodd` verdeckt Windungsfehler; `nonzero` braucht umgedrehte Löcher | **geschlossen** | `--fill-rule {evenodd,nonzero}`, Default `nonzero` bei `--target 3d`, `evenodd` auf Screen. Loch-Erkennung: `classify_holes` zählt Even-Odd-Schachtelungstiefe über einen Punkt-in-Polygon-Test (Strahl vom **linkesten** Scheitelpunkt jedes Rings — kann den eigenen Ring nie treffen). `orient_for_nonzero` dreht genau die Ringe mit ungerader Tiefe um (`reverse_ring`, bei Kubikketten pro Kurve die Kontrollpunkte tauschen). Tests: `nesting_classifies_holes` (2- und 3-fach verschachtelt), `orient_reverses_holes_only` (Außenring bleibt, Loch kippt), `spline_donut_reverses_the_hole_and_renders_mm` (echter Tracer-Output: Loch-Flächenzeichen wird negativ), `evenodd_target_does_not_reorient` (unter evenodd bleibt alles unberührt). |
| 3 | Offene Pfade (kein `Z`/Ende ≠ Start) | **geschlossen für Kubikketten, teilweise für Polygone** | `find_open_rings` erkennt nicht schließende Kubikketten (Start der ersten ≠ Ende der letzten Kurve) — `prepare` bricht mit `ThreedError::OpenPath` ab (fail loud, Koordinaten in der Meldung). Test: `open_cubic_chain_is_detected`. Polygone sind per `Z` immer geschlossen; stattdessen werden degenerierte Ringe (< 3 Eckpunkte, eingeschlossene Fläche ≈ 0) abgewiesen (`DegenerateRing`, Test `degenerate_ring_is_detected`); doppelte Knoten werden defensiv entfernt und gezählt (`duplicate_nodes_are_removed`). **Rest:** Ein Abbruch in `walk_loop` bei `max_steps` (`trace.rs:328`) ist an einem *vereinfachten* Polygonring nicht mehr nachweisbar — er äußert sich dann als degenerierter oder selbstschneidender Ring und wird von diesen Checks gefangen. `trace.rs` gehört A5; Rückmeldung dokumentiert. |
| 4 | Selbstschnitte | **geschlossen (Blocker)** | `count_ring_self_intersections`: Kubikketten über `curve::count_self_intersections(chain, 8)`, Polygone über einen eigenen zyklischen Segment-Kreuzungstest (gleiche strikte Semantik: gemeinsame Endpunkte zählen nicht). `prepare` lehnt jeden Ring mit ≥ 1 Selbstschnitt ab (`ThreedError::SelfIntersecting`). Test: `self_intersecting_ring_is_detected` (asymmetrische Sanduhr mit Restfläche — nur der Kreuzungstest greift hier). |
| 5 | Mindestwandstärke (0,4-mm-Düse) | **als Warnung implementiert** | `thin_walls(layers, mm_per_px, nozzle_mm)`: symmetrische abgetastete Punkt-zu-Segment-Distanz (192 Samples, BBox-Vorfilter, **zyklish** inkl. Abschlusskante) je Ringpaar einer Ebene; Meldung in **mm der Dokument-Skala**. Kein Blocker (der Düsendurchmesser ist keine harte Grenze). Test: `thin_walls_warn_below_the_nozzle` (10-px-Spalte = 0,5 mm: still bei 0,4 mm Düse, Warnung bei 0,6 mm). |
| 6 | Kurvengenauigkeit / Abflachung | **implementiert** | `--flatness <px>` flacht Kubikketten per de-Casteljau-Rekursion (Abbruch, wenn beide Kontrollpunkte innerhalb der Toleranz der Sehne liegen) in Polygone; `0` (Default) lässt die Béziers stehen. Test: `flatten_stays_within_tolerance` (jede der 64-fach abgetasteten Kurvenpunkte innerhalb der Toleranz am Polygon). |
| 7 | Mehrfarbigkeit / Multimaterial | **offen (bewusst)** | Ein Pfad pro Farbebene bleibt unverändert (der empfohlene Ausgangspunkt). Ein Pfad pro *zusammenhängender Komponente* würde Änderungen an `trace.rs`/`pipeline.rs` brauchen (A5/Lead) und ist nicht Teil dieses Arbeitspakets. |

### 11.1 Neue CLI-Oberfläche (in `src/cli.rs`, abgegrenzter Block)

Gemäß `docs/PARAMS.md` §5: `--target {screen,3d}` (Default `screen`),
`--width-mm`, `--height-mm` (mm, > 0; nur einer nötig, der andere folgt dem
Seitenverhältnis), `--nozzle` (mm, Default 0,4), `--flatness` (px, Default 0),
`--fill-rule {evenodd,nonzero}` (Default: `nonzero` bei 3d, `evenodd` auf
Screen). Alle Funktionen sind als `Config::is_3d()`,
`Config::effective_fill_rule()` und `Config::threed_options()` gebündelt;
Validierungsfehler (`unknown --target '4d'`, `--width-mm must be positive`, …)
enden mit Exit-Code 2.

### 11.2 Was noch offen ist (und warum)

1. **Pipeline-Anbindung** — `pipeline.rs`/`main.rs` gehören dem Lead. Nötig
   sind genau zwei Zeilen: `mod threed;` in `main.rs` (alphabetisch nach
   `mod svg;`) und in `pipeline::render_from` der 3D-Zweig
   (`if cfg.is_3d() { threed::render_document(&mut layers, w, h, &cfg.threed_options(), title) }`
   statt `svg::render(..)`). Solange das fehlt, parsen die Flags korrekt, die
   Ausgabe bleibt aber Screen — deshalb sind `render_document`,
   `Config::is_3d`/`threed_options` und `ThreedReport` zur Zeit
   `#[allow(dead_code)]`. Verifikation dieser Zeilen wurde in dieser Sitzung
   **mit temporär eingefügtem `mod threed;`** durchgeführt (70/70 Tests,
   15/15 Pixel-Suite) und die Zeile danach wieder entfernt.
2. **`--report`-Ausgabe** — `ThreedReport::report_lines()` liefert die Zeilen
   (Physische Größe, mm/px, Fill-Rule + gedrehte Löcher, abgeflachte Ringe,
   Thin-Wall-Liste); das Andocken an `print_quality_report` (`main.rs`,
   Lead) fehlt noch.
3. **Blender-/Bambu-Beleg** — in dieser Umgebung nicht möglich; die 3D-Mathematik
   ist stattdessen numerisch verifiziert (Unit-Tests + §11-Tabelle).
4. **`walk_loop`-`max_steps`-Rest** — siehe §3 (gehört `trace.rs`, A5).

---

## Quellenverzeichnis

* W3C SVG 1.1, §7.11 *Units* — `https://www.w3.org/TR/SVG11/coords.html`
* MDN, `fill-rule` — `https://developer.mozilla.org/en-US/docs/Web/SVG/Attribute/fill-rule`
* MDN, SVG-Längen/Einheiten — `https://developer.mozilla.org/en-US/docs/Web/SVG/Content_type/length`
* Prusa Knowledge Base, *Layers and perimeters* —
  `https://help.prusa3d.com/article/layers-and-perimeters_1748`
* Prusa Knowledge Base, *FAQ / Modellreparatur* —
  `https://help.prusa3d.com/article/faq-prusaslicer_1789`
* Blender Manual, *Import-Export: Scalable Vector Graphics (SVG)* —
  `https://docs.blender.org/manual/en/latest/addons/import_export/curve_svg.html`
* Community-Berichte (Blender-Artists / StackExchange) zum SVG-Import-
  Skalierungsproblem („1000× too big“, „scale 0.001“) — recherchiert via
  WebSearch, bestätigt durch die Meter-Szenen-Einheit und fehlende 96-dpi-
  Umrechnung des Importers.
* Projektintern: `src/svg.rs`, `src/trace.rs` (`walk_loop`, `polygon_area`),
  `src/curve.rs` (`count_self_intersections`, `flatten`), `src/pipeline.rs`,
  `README.md` §2.3 (1-px-Saum zwischen Farbflächen).
