# Konverter-Probleme — Ursachen, Wirkungen, Fixes

Recherche der Fehlerklassen, die PNG→SVG-Konverter in der Praxis treffen,
plus die jeweilige Ursache → Wirkung → Fix-Analyse für `png2svg`.

Die Geometrie ist ein Port von `visioncortex/vtracer` (`src/curve.rs`:
Ecken → 4-Punkt-Subdivision → Schneider-LSQ-Bézier → Handle-Retraktion).
Der Tracer läuft die „Cracks" zwischen Innen-/Außen-Pixeln ab
(`src/trace.rs`), die Farbreduktion liegt in `src/quantize.rs`, der
PNG-Codec in `src/png/**`.

Status-Legende: **[FIXED]** = in dieser Welle in obigen Dateien gelöst;
**[OFFEN]** = bewusst offen gelassen, mit Grund und (falls zuständig) anderem
Agenten.

---

## 1. Farbverläufe / Banding (Posterization)

- **Ursache.** Ein Verlauf hat tausende von Farbstufen; die Quantisierung
  reduziert auf `N` Palettenfarben (median cut + k-means). Jede Stufe wird auf
  den nächsten Paletteneintrag gerundet → sichtbare Bänder statt weichem
  Übergang. Das ist die Definition von *Posterization* (Baidu/„posterization").
- **Wirkung.** Harte Farbstufen im Verlauf, Kontrastverlust in sanften
  Übergängen. `gradient.png` mit `--colors 12` zeigt genau diesen Effekt; der
  `mean colour error` im Verifier misst den Quantisierungsverlust.
- **Fix.** Echtes Banding ist *inhärent* zur Palettenreduktion und im
  Flat-Fill-SVG-Modell nicht vollständig vermeidbar. Wirksame Hebel:
  1. Mehr Farben (`--colors`) — linearer Aufwand, linear weniger Banding.
  2. Bessere Palettenplatzierung (k-means ist bereits aktiv, `kmeans>0`).
  3. **Verlaufserkennung** (einen linearen/radialen Verlauf in ein SVG
     `<linearGradient>` übersetzen) — eigenes Feature, gehört in die
     SVG-Erzeugung (`src/svg.rs`, A6) bzw. Erkennung (neue Geometriestufe,
     Lead).
- **Status: [OFFEN]** — nur über Heuristik/mehr Farben linderbar; echte
  Verlaufs-Vektorisierung ist neues Feature außerhalb dieses Wave-1-Scope.
  `verify_svg.py` rechnet Banding ohnehin als *quantisation error* (nicht als
  Geometriefehler), also wird die Pixelgüte dadurch nicht verfälscht.

---

## 2. Anti-Aliasing-Säume (Farb-Fringe an Kanten)

- **Ursache.** An jeder Kante zwischen zwei Regionen vereinfacht jede Region
  ihre Kontur *unabhängig* (Douglas-Peucker bzw. Bézier-Fit mit Toleranz).
  Die geteilte „Crack-Line" wird von beiden Seiten für sich beansprucht; die
  später gezeichnete Schicht gewinnt ein 1-Px-Band. Im Spline-Backend kommt
  die `outset_ratio`-Bias dazu (die Kontur wird ~0.7 Px nach außen geschoben,
  damit Treppchen kollabieren), was den Versatz verstärkt.
- **Wirkung.** Ein 1-Px breiter Farbsaum entlang gemeinsamer Kanten. Im
  Verifier als `colour fringe` (geteilt durch interne Kantenpixel) messbar;
  die Bulk-Kennzahlen (IoU, Coverage, inland errors) bleiben aber exakt, weil es
  ein *geteilter Kantenversatz* ist, kein verlorenes Volumen.
- **Fix.** Saubere Lösung = **Mosaik-/Shared-Boundary-Compositing**: Regionen
  werden gemeinsam rasterisiert und der Crack exakt halbiert, statt ihn
  unabhängig zu vereinfachen. Das ist eine Änderung an der Tracing-Architektur
  (mehrfach benachbarte Masken statt eine Maske pro Farbe) und damit
  cross-file.
- **Status: [OFFEN]** — braucht gemeinsame Kantenbehandlung über Farbgrenzen
  hinweg; Dokumentation in `verify_svg.py` bereits korrekt als „erwarteter
  Seam". Wird als Feature für eine spätere Welle notiert (Lead).

---

## 3. Dünne Linien & 1-Pixel-Details

- **Ursache.** Eine 1-Px-Linie ist in der Pixelmaske eine 1 Px breite Insel.
  Der Tracer zeichnet ihre **beiden** Längskanten; bei Diagonalen liegen diese
  <1 Px auseinander und verschmelzen bei der Vektorisierung zu einem
  <1 Px breiten Sliver oder verschwinden im Rauschfilter (`--min-area`).
  Sub-Pixel-Striche (z.B. 0.5 Px) sind im Raster gar nicht mehr als zusammenhängend
  repräsentiert.
- **Wirkung.** Dünne Linien werden zu fadenscheinigen Schläuchen oder fallen
  komplett weg; feine Gitter/Netze brechen auf.
- **Fix.** Grundsätzlich limitiert durch die Rasterauflösung (kein
  Sub-Pixel in einem Pixel-Tracer). Praktische Hebel: `--min-area` niedrig
  lassen (0), `--fit polygon` mit `--tolerance 0` für maximalen Erhalt,
  hochauflösendes Quellbild. Eine echte „Linien-Erhaltung" bräuchte
  spezialisierte Mittelachsen-Extraktion (neues Feature).
- **Messung (Welle 2, `thin_features_survive_down_to_the_raster_limit`).**
  Der Rand ist vermessen und als Test fixiert:
  - 1-px **horizontale/vertikale** Linien überleben ab Länge 2 (Fläche =
    Länge ≥ `min_area` 2) — bei jedem `min_area`-Wert, deren Perimeter die
    Schwelle reicht (Rettung `perimeter >= 6·√area`: unter `min-area 40`
    überleben 1-px-Linien ab Länge 19).
  - Ein **einzelnes Pixel** fällt als Speckle (Perimeter 4 < 6·√1) — es ist
    von Salz-und-Pfeffer-Rauschen ununterscheidbar.
  - Eine **diagonale** 1-px-Linie fragmentiert in *einen Ring pro Pixel*,
    weil der Crack-Walker nur kantennachbarschaftliche Pixel verbindet; jedes
    Fragment ist speck-förmig, daher fällt die Linie unter Default-
    `min-area` komplett heraus. `--min-area 1` erhält sie als Pixel-
    Treppe — genau das, was im Raster steht.
  - Sub-Pixel-Striche existieren im Raster nicht; der Tracer kann sie nicht
    rekonstruieren.
- **Status: [OFFEN]** — die Rastergrenze ist **mit Zahlen bestätigt**: alles,
  was ≥ 1 px breit und ≥ 2 px lang ist, überlebt; der Verlust beschränkt sich
  auf Fälle, die *pro Pixel* nicht von Rauschen unterscheidbar sind
  (Einzelpixel, diagonale Haarlinien). Bewusst nicht gefakt.

---

## 4. Text / kleine Schrift

- **Ursache.** Schriften bestehen aus vielen dünnen Strichen, Serifen und
  Lücken im Sub-Pixel-Bereich (siehe §3). Kleine Schriftgrößen haben
  Strichbreiten <1 Px; Buchstabenlücken sind 1 Px oder schmaler.
- **Wirkung.** Buchstaben verschwimmen oder verschmelzen, Lesbarkeit geht
  verloren; bei Farbschriften kommt §1 (Banding) oben drauf.
- **Fix.** Siehe §3; zusätzlich: hochauflösend vektorisieren und ggf.
  nachträglich als `<text>` neu setzen (außerhalb des Tracers). Kein
  OCR/Text-Verständnis im Scope.
- **Status: [OFFEN]** — Unterfall von §3.

---

## 5. Transparenz / Halbschatten (semi-transparent pixels)

- **Ursache.** PNG speichert pro Pixel eine Alpha-Stufe (0–255). Der Konverter
  arbeitet binär: `alpha >= alpha_threshold` → sichtbar, sonst Hintergrund.
  Ein Pixel mit Alpha 40 % wird entweder als undurchsichtig *oder* als
  transparent behandelt → ein harter Schnitt mitten im Halbschatten.
- **Wirkung.** Ein „Halo" (durchscheinender Rand) um halbtransparente Formen;
  weiche Schatten werden zu harten Kanten. Im Flat-Fill-SVG (eine Farbe pro
  `<path>`, keine Verläufe/Opacity-Verläufe) lässt sich Partial-Alpha pro
  Region nicht darstellen.
- **Fix (Versuch).** Ein naheliegender Fix — einen transparenten Randpixel
  der Farbe seiner *undurchsichtigen* Nachbarn zuzuweisen — funktioniert in
  der Praxis **nicht**: ein Halbschatten-Pixel liegt *genau* auf der Grenze
  zwischen Form und Hintergrund und hat Nachbarn *beider* Regionen, also keinen
  eindeutigen Besitzer. Jede Heuristik würde hier falsch raten.
- **Fix (echt).** Partial-Alpha braucht entweder `<path fill-opacity>` pro
  Region oder (besser) Verlaufs-/„soft edge"-Modellierung in `src/svg.rs`
  (A6) plus ein CLI-Flag (A4). Die binäre Maske bleibt korrekt.
- **Status: [OFFEN]** — Flat-Fill-Modell; echte Lösung in SVG-Erzeugung (A6)
  + Flag (A4). Tracer-Verhalten ist korrekt (transparente Pixel → Hintergrund).

---

## 6. Riesige Bilder (very large images)

- **Ursache.** `trace_rings` alloziert ein `BitSet` der Größe
  `(w+1)*(h+1)*4` Bits und iteriert über jeden Pixel × 4 Richtungen; pro
  Farbe wird eine bool-Maske der Größe `w*h` gebaut. Für `N` Farben ist das
  `O(N·w·h)` plus die Konturverfolgung.
- **Wirkung.** Speicher und Zeit skalieren mit Bildgröße × Farbzahl. Bei
  1600×1600 (`big-1600.png`, 8 Farben) ist das unkritisch (~20 Mio Op /
  Farbe). Bei extremen Größen (10k×10k) wird die `BitSet`-Allokation groß,
  bleibt aber linear — im Gegensatz zu Potrace (`O(n²)`, siehe
  VTracer-Vergleichsartikel).
- **Fix.** Architektur ist bereits `O(n)` (linear), ein entscheidender
  Vorteil gegenüber Potrace. Robustheit: `max_steps` in `walk_loop` begrenzt
  die Schleife hart (kein Hang bei kaputten Eingaben); `edge_index` nutzt
  `usize` (kein 32-bit-Overflow bei üblichen Größen). Für Extreme (>65k Kanten
  pro Achse) wäre ein Chunking sinnvoll — aktuell nicht nötig.
- **Status: [FIXED (Architektur)]** — linear skalierend; harte Schleifen-
  begrenzung vorhanden. Expliziter „open path"-Schutz s. §9.

---

## 7. Speckle-Rauschen (salz-und-Pfeffer)

- **Ursache.** Einzelne Rauschpixel (1–2 Px) oder kurze 1-Px-Striche
  erzeugen winzige Inseln in der Maske.
- **Wirkung.** Dutzende mikroskopischer Konturen, die Datei aufblähen und beim
  Rendern als Rauschen erscheinen.
- **Fix.** `trace_rings` verwirft Ringe, deren Fläche (Shoelace) `< min_area`
  ist (`min_area` Default 2.0). Ein 1-Px-Fleck (Fläche 1.0) fällt damit weg;
  `--min-area 0` hebt den Filter auf (bewusste Nutzerwahl).
- **Status: [FIXED]** — Regressions-Test in `src/trace.rs`
  (`single_pixel_speck_dropped`, `salt_and_pepper_specks_dropped`).

---

## 8. Geschlossene vs. offene Pfade (closed vs open paths)

- **Ursache.** `walk_loop` läuft eine Kante bis zur Rückkehr zum Start
  (`cx==sx && cy==sy`). Nur bei einem defekten/überlangen Pfad bricht die
  `max_steps`-Schleife ab und liefert einen **offenen** Ring.
- **Wirkung.** Ein offener Ring, der als geschlossen behandelt wird, erhält
  einen falschen schließenden Sehnenzug (Chord) → ein zusätzlicher, falscher
  Rand im SVG. Für 3D-Nutzung (Blender-Extrude, Slicer) bedeutet ein nicht
  geschlossener Pfad ein undichtes Band → *non-manifold* (Rückmeldung
  svg3d-engineer, §10).
- **Fix.** `walk_loop` liefert jetzt ein `closed`-Flag; `trace_rings` wirft
  nicht geschlossene Ringe weg, statt sie still zu schließen. Alle erzeugten
  Konturen sind damit garantiert geschlossen (Invariante, auf allen 15
  Verify-Bildern geprüft: 0 offene Ringe).
- **Status: [FIXED]** — `src/trace.rs`, Tests `walk_loop_closes_on_normal_input`,
  `walk_loop_reports_open_when_capped`, Invarianz-Test `rings_always_closed`.

---

## 9. Doppelte / fast doppelte Konturen (duplicate / near-duplicate contours)

- **Ursache.** Dieselbe Maske kann theoretisch zweimal dieselbe Schleife
  liefern (Selbstberührung der Kontur, oder ein 1-Px-Sliver, der als
  Innen- *und* Außenkontur erscheint). Viel häufiger: zwei *verschiedene*
  Farbmasken erzeugen an einer gemeinsamen Kante fast deckungsgleiche Konturen
  (s. §2, „colour fringe").
- **Wirkung.** Redundante `<path>`-Elemente, aufgeblähte Datei, bei 3D
  überlappende Flächen.
- **Fix.** `dedup_rings` in `trace_rings` entfernt innerhalb *einer* Maske
  deckungsgleiche Konturen (gleiche Punktzahl, jeder Punkt <0.5 Px). Die
  cross-region-Variante (§2) bleibt bewusst offen (Mosaik-Compositing nötig).
- **Messung cross-region (Welle 2).** Auf allen 13 Fixtures (testdata,
  extra, smooth, editor) mit Default-Parametern vermessen — Ringe pro
  Farbmaske, exakte deckungsgleiche Paarungen über Regionsgrenzen
  (gleiche Punktzahl, jeder Punkt <0.5 Px, rotations tolerant) und
  gemeinsame Kantenlänge (identische Gitterkanten beider Umlaufrichtungen):

  | Bild | Ringe | exakte Paare | Paare mit geteilter Kante >2px | geteilte Kantenlänge | Gesamtkonturlänge |
  |---|---|---|---|---|---|
  | gradient.png | 16 | 0 | 18 | 987 | 4192 |
  | icon-gray.png | 5 | 2 | 2 | 704 | 1920 |
  | logo-interlaced.png | 5 | 0 | 0 | 0 | 1458 |
  | logo.png | 5 | 0 | 0 | 0 | 1458 |
  | palette4.png | 4 | 0 | 3 | 176 | 716 |
  | extra/big-1600.png | 199 | 0 | 0 | 0 | 57444 |
  | extra/gray-alpha.png | 1 | 0 | 0 | 0 | 272 |
  | extra/rgb-trns.png | 1 | 0 | 0 | 0 | 256 |
  | extra/rgb16.png | 3 | 1 | 1 | 240 | 880 |
  | smooth/disc.png | 3 | 1 | 1 | 400 | 1312 |
  | smooth/rings.png | 11 | 5 | 5 | 1440 | 3392 |
  | smooth/rounded.png | 3 | 1 | 1 | 380 | 1272 |
  | editor/fragments.png | 35 | 17 | 17 | 388 | 1160 |
  | **Summe** | | **27** | **48** | **4715 (6,23 %)** | **75732** |

- **Auswertung der 27 exakten Paarungen.** Jede einzelne ist die
  Loch-Kontur einer Farbe, die **exakt** auf der Außenkontur der Insel
  *innerhalb* dieses Lochs liegt (andere Farbmaske). Beide Ringe sind
  semantisch **notwendig**: entfernt man den Loch-Ring, füllt die Ringform
  ihr Loch; entfernt man den Insel-Ring, verschwindet die Insel. Disjunkte
  Masken können sich außerdem nie *seitlich* exakt decken (gemeinsame
  Geraden sind nur Teilstücke unterschiedlich langer Ringe) — alle
  partiellen Überlappungen (48 Paare, 4715 px = 6,23 % der Konturlänge)
  sind legitime gemeinsame Kanten aus §2, für deren Halbierung das
  Mosaik-Compositing nötig ist (Architektur, Lead). Test
  `cross_region_coincidences_are_required_not_redundant` pinnt diesen
  Befund synthetisch.
- **Status: [FIXED (intra-mask)]** — `src/trace.rs`, Test
  `duplicate_rings_collapsed`; Integrationsschutz
  `traced_composite_shapes_have_no_duplicate_rings`. Cross-region:
  **[OFFEN — mit Zahlen]**: nicht redundante, sondern gepaarste
  Loch/Insel-Konturen; sicheres Entfernen würde Mosaik-Compositing (§2)
  voraussetzen.

---

## 10. Determinisismus

- **Ursache.** Die Paletten-Bildung sortiert die Histogramm-`Entry`s nur nach
  Häufigkeit; bei Gleichstand bestimmte die (pro Prozess zufällig
  seedende) `HashMap`-Iterationsreihenfolge die Palette → bei Bildern mit
  vielen gleich häufigen Farben (glatte Verläufe) lieferte jeder Lauf eine
  *andere* Palette → anderes SVG.
- **Wirkung.** Nicht reproduzierbare Ausgabe; CI/Diff-Tests schlagen fehl;
  Cache/Hashing von SVGs bricht.
- **Fix.** Totale Ordnung in `quantize.rs`: nach Häufigkeit, dann nach
  `(r,g,b)`. Die Pixel→Label-Zuweisung ist ohnehin schlüsselgebunden
  (`rgb_key`), also deterministisch. Zwei Läufe liefern byte-identische SVGs.
- **Status: [FIXED]** — bereits in `quantize.rs`; neuer Regressions-Test
  `quantize_is_deterministic` (Palette + Labels identisch über zwei Läufe) und
  ein Shell-Check (zweimal konvertieren → `diff` = 0 Byte).

---

## 11. Selbstschnitte (self-intersections) — Rückmeldung svg3d-engineer

- **Ursache.** Ein Bézier-Fit kann bei fast-gegensinnigen Endtangenten
  überschießen und eine kleine Schleife erzeugen; das ist genau das, was
  `retract_handles` verhindern soll.
- **Wirkung.** Eine Schleife im Pfad → im Slicer „self-intersecting" (ClipperLib
  crasht / falsche Perimeter). Für evenodd im Bild unsichtbar, für 3D (nonzero)
  kritisch.
- **Fix.** `retract_handles` kollabiert sich kreuzende Handles auf den
  Schnittpunkt; zusätzlich begrenzt `generate_bezier` die Handle-Länge auf die
  Sehnenlänge (Overshoot-Schutz). `count_self_intersections` existiert bereits
  zur Messung. Neuer Regressions-Test bestätigt 0 Selbstschnitte auf
  `disc/rings/rounded` (Spline).
- **Status: [FIXED (Bericht+Test)]** — `src/curve.rs`, Test
  `smooth_shapes_have_no_self_intersections`. Für 3D als Blocker gelten: die
  Erkennung existiert; das *Durchsetzen* als Abbruch im `--target 3d`-Pfad
  gehört in `src/threed.rs` (A6).

---

## 12. Falsche Windung (winding) — Rückmeldung svg3d-engineer

- **Ursache.** Der Tracer läuft *alle* Ringe gleichsinnig (Shoelace-Fläche
  immer positiv, `trace.rs:169-176`), im Gegensatz zu visioncortex, das Löcher
  gegensinnig läuft. Mit `fill-rule="evenodd"` (unser Default) ist das
  korrekt — Löcher werden automatisch ausgespart.
- **Wirkung.** Für das robustere `nonzero` (3D-Extrusion) müssen Löcher
  umgekehrt zur Außenkontur laufen, sonst füllt nonzero das Loch zu.
- **Fix.** Im Bild-Backend korrekt (evenodd). Für 3D: `threed.rs` muss
  Loch-Ringe umdrehen; dazu muss `Layer` Außenkontur/Hohlraum trennen (aktuell
  nicht der Fall) — Punkt-in-Polygon-Klassifikation nötig.
- **Status: [OFFEN]** — `src/threed.rs` (A6). Unterlying-Tracer liefert bereits
  korrekte Verschachtelung für evenodd.

---

## 13. `serve` schreibt eine SVG neben die Eingabe-Datei

- **Ursache.** `png2svg serve testdata/editor/fragments.png --port 8802`
  schrieb/erneuerte beim Klick auf „Save SVG" `testdata/editor/fragments.svg` —
  also ins *Verzeichnis der Eingabe*, weil `POST /api/save` als Default-Ziel
  `input.with_extension("svg")` benutzte.
- **Wirkung.** Jeder Serve-Lauf mit Save-Klick (und damit jeder QA-Harness-Lauf
  im State „export") dirty das Arbeitsverzeichnis. Das Fixture
  `testdata/editor/fragments.svg` ist bewusst mehrfarbig (18 Flächen, 4 Farben)
  weil es die Mini-Flächen für den Merge-Test bereitstellt — nach dem Save
  kollabiert es auf eine einzige blaue Fläche (4082 B, 2 Pfade statt 4).
  Das ist dem Team im Verlauf des Tages **drei mal** aufgefallen.
- **Repro (vor dem Fix, gemessen).** `POST /api/save` antwortete
  `{"ok":true,"path":"testdata/editor/fragments.svg","bytes":4082}`;
  `git status --short` zeigte danach ` M testdata/editor/fragments.svg`
  (Blob-Wechsel 6ff970b → 118ef7e, 4 Pfade → 2).
- **Fix (Welle 2, Root-Cause).** `serve` schreibt nicht mehr neben die
  Eingabe. `POST /api/save` schreibt ohne explizites `-o` nach
  `<temp>/png2svg/<stem>.svg` (OS-Tempverzeichnis, `save_target`/
  `default_save_path` in `src/server.rs`); ein explizites `-o` gilt
  unverändert. Der Server schreibt beim Start **gar keine** Datei — die
  Vorschau kommt aus dem Speicher (`/api/svg`), und der „Download"-Link der
  UI bleibt der dateilose Exportweg. Antwortform, Statuscodes und alle
  anderen Routen sind unverändert; `editor_smoke.py` (liest die
  zurückgegebene Datei) und `qa.js` (Readout endet auf `.svg`) bleiben grün.
- **Nach dem Fix (gemessen).** `POST /api/save` antwortet
  `{"ok":true,"path":"C:\\\\Users\\\\...\\\\Temp\\\\png2svg\\\\fragments.svg","bytes":4082}`;
  `git status --short` zeigt nach dem Save nur noch die eigenen Quell-Edits,
  der Fixture-Blob bleibt 6ff970b.
- **Status: [FIXED]** — `src/server.rs`; Tests
  `save_defaults_outside_the_input_directory`,
  `save_target_honours_an_explicit_output` und der Ende-zu-Ende-Test
  `save_route_writes_outside_the_input_directory` (echter Socket, echter
  PNG-Input, Save landet im Tempverzeichnis, kein Geschwister-Pfad neben
  der Eingabe).

---

## Zusammenfassung

| # | Klasse | Status | Datei |
|---|--------|--------|-------|
| 1 | Farbverläufe/Banding | OFFEN (Feature) | svg.rs (A6) |
| 2 | AA-Säume | OFFEN (Mosaik) | arch (Lead) |
| 3 | Dünne Linien/1Px | OFFEN (Rastergrenze, gemessen) | trace.rs |
| 4 | Text/kleine Schrift | OFFEN (UFall §3) | — |
| 5 | Transparenz/Halbschatten | OFFEN (svg.rs A6 + Flag A4) | svg.rs (A6) |
| 6 | Riesige Bilder | FIXED (O(n)) | trace.rs |
| 7 | Speckle-Rauschen | FIXED | trace.rs, quantize.rs |
| 8 | Offene vs. geschl. Pfade | FIXED | trace.rs |
| 9 | Doppelte Konturen | FIXED (intra) / OFFEN (cross, gemessen: Loch/Insel-Paare) | trace.rs |
| 10 | Determinisismus | FIXED | quantize.rs |
| 11 | Selbstschnitte | FIXED (Test) | curve.rs |
| 12 | Falsche Windung | OFFEN (threed.rs A6) | threed.rs (A6) |
| 13 | `serve` schreibt neben die Eingabe | FIXED (Tempverzeichnis) | server.rs |
