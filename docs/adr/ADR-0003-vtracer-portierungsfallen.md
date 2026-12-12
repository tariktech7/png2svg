# ADR-0003 — Die drei vtracer-Portierungs-Fallen

**Status:** Angenommen. **Autor:** A1 (`architect`), nachgezogen vom Lead.
**Betrifft:** `src/curve.rs`, `src/trace.rs`, `src/quantize.rs`.
Quelle der Wahrheit: Code-Kommentare `curve.rs:175-205`, `curve.rs:563-609`,
`trace.rs:242-253, 310-318`.

---

## 1. Kontext

Die Spline-Geometrie ist ein **Port** von `visioncortex/vtracer`
(`curve.rs:9-34`, ADR-0001), keine Neuerfindung. Ein Port ist aber kein
Copy-Paste: vtracer codiert implizites Wissen in winzigen Details, die beim
Übertragen leicht verloren gehen. **Drei** dieser Fallen haben bei uns real
Schaden angerichtet — jede ist über einen konkreten Bildartefakt aufgefallen
und mit einem Regressions-Test festgenagelt:

| Falle | Symptom | Regressionstest |
|---|---|---|
| 1. Schneider-System fast singulär | 130°-Cusp auf `rings.png` | `shallow_slice_does_not_overshoot` |
| 2. Walker emittiert nur Richtungswechsel | `icon-gray.png` verliert 17 % Fläche | `rectilinear_outline_keeps_every_corner` |
| 3. `clockwise` aus dem gebauten Ring | 177°-Knicke an Löchern | `annulus_boundary_has_no_cusp`, `finds_hole_as_second_ring` |

## 2. Entscheidungen

### Falle 1 — Schneider-Nahe-Singularität

Das 2×2-Kleinste-Quadrate-System (`generate_bezier`, `curve.rs:538-617`) ist
singulär, wenn die Endtangenten **parallel oder antiparallel** sind.
Antiparallel ist der **Normalfall**: ein glatter Bogen geht vorwärts heraus
und kommt rückwärts an — die Determinante ist also *immer* klein. Auf
kurzen, fast geraden Scheiben kollabiert sie: eine 5-px-Sehne kam mit
**7 px langen Handles** zurück, die Kurve schlingt sich selbst.
`retract_handles` repariert das **nicht**, weil die Handles einander nie
*kreuzen* — sie schießen nur am fernen Endpunkt vorbei (`curve.rs:563-569`).

**Wachtest mit Konditionierungszahl:** `det / (c00 * c11)` liest sich auf
symmetrischen Stützstellen als `1 - (t_l · t_r)²` = `sin²` des
Tangentenwinkels; unter `1e-2` (Tangenten innerhalb ~6° entgegengesetzt)
fällt die Lösung auf das **Wu/Barsky-Heuristik `chord/3`** zurück —
und das ist dort nicht bloß sicher, sondern *genau*: optimales Handle für
Bogenwinkel `a` ist `(4/3) r tan(a/4)`, was für `a < 20°` auf ~1 % mit
`chord/3` übereinstimmt (`curve.rs:571-592`). Zusätzlich eine harte Kappe:
kein Handle darf sein eigenes Endpunkt passieren (`curve.rs:594-609`).

### Falle 2 — Der Walker emittiert nur an Richtungswechseln

`walk_loop` (`trace.rs:263-338`) gibt **nur** an Richtungswechseln einen
Scheitelpunkt aus (`trace.rs:310-318`). Gibt man *jedes* Gittereck aus,
zündet `remove_staircase`'s 1-px-Schritt-Test (`l1 == 1.0`,
`curve.rs:184-199`) auch auf **gewöhnlichen geraden Kanten** und schrägt
**jede 90°-Ecke** ab — `icon-gray.png` verlor so 17 % seiner Fläche.
Stufen (diagonale) Kanten sind unbetroffen: dort ist jeder Schritt ein
Richtungswechsel.

### Falle 3 — `clockwise` kommt aus dem gebauten Ring, nicht aus der Nestingtiefe

`remove_staircase` braucht die Information, welche Seite der Traversierung
*außerhalb des Materials* liegt, damit das Fallenlassen eines 1-px-Schritts
die Kontur nach außen schiebt statt sie einzubeulen (`curve.rs:175-176`).
Unsere Walker windet **jede** Schleife gleich herum — äußere Grenze **und**
Loch. vtracer nimmt stattdessen ein Richtungs-Flag und windet Löcher
entgegengesetzt (deshalb `image_to_splines` mit `i == 0` → `false` für
Löcher, `trace.rs:246-249`).

**Entscheidung:** `clockwise` wird aus dem Ring abgeleitet, den wir
tatsächlich gebaut haben — `polygon_area(&ring) > 0.0` (`trace.rs:253`) —
und nicht aus der Nestingtiefe. Übergibt man für Löcher `false`, werden sie
zerstört (177°-Knicke); die Ableitung hält Walker und Filter konsistent.

## 3. Konsequenzen

* Das SVG verwendet `fill-rule="evenodd"` (`svg.rs:137`); in Kombination mit
  korrekt gewundenen Löchern rendert das in Blender/Bambu korrekt — das ist
  die Grundlage für ADR/Arbeit `--target 3d` (`docs/SVG-3D.md`).
* Die drei Fallen sind die Begründung, warum `src/curve.rs` ein **Port und
  nicht eine Nachbildung** ist: jede Abweichung vom Original wäre hier ein
  subtiler Geometriefehler, kein Stilproblem.
* Phase-B-Filter aus `docs/CONVERTER-ISSUES.md` setzen darauf auf:
  `remove_speckles` (VTracer `filter_speckle`, `SPECKLE_MAX_AREA = 2`,
  `quantize.rs`), `despeckle_labels` (1-px-Specks raus, 1-px-Linien
  bleiben) und `keep_ring` (lange dünne Ringe mit
  `perimeter >= 6·√area` aus `min_area` retten, `trace.rs`).

## 4. Belege (Code-Referenzen)

| Behauptung | Stelle |
|---|---|
| System singulär bei antiparallelen Tangenten (Normalfall) | `curve.rs:563-569` |
| Konditionierungszahl `det/(c00*c11)` = `sin²` des Winkel | `curve.rs:571-577` |
| Schwelle `1e-2` → Wu/Barsky `chord/3` | `curve.rs:578-592` |
| Kappe: kein Handle über das eigene Endpunkt | `curve.rs:594-609` |
| Staircase-Test `l1 == 1.0` | `curve.rs:184-199` |
| Walker emittiert nur an Richtungswechseln | `trace.rs:310-318` |
| Walker windet Löcher gleich herum | `trace.rs:246-249` |
| `clockwise = polygon_area(&ring) > 0.0` | `trace.rs:253` |
| Regressionstests | `curve::tests::{shallow_slice_does_not_overshoot, rectilinear_outline_keeps_every_corner, annulus_boundary_has_no_cusp}`, `trace::tests::finds_hole_as_second_ring` |

## 5. Verworfene Alternativen

* **Jacobis statt Normalgleichungen:** numerisch stabiler bei
  Schleifensystemen, aber für 2×2 deutlich teurer und das Problem liegt in
  den *Tangenten*, nicht im Löser.
* **`det < 1e-12` als Schwelle (wie das Original):** zu spät — die
  Lösungen explodieren schon lange bevor die Determinante exakt
  verschwindet; ein Größen-Test auf die *Kondition*, nicht auf den
  Determinanten, ist nötig.
* **Jeden Gittereck emittieren und später degenerierte Punkte filtern:**
  Filter sieht degenerierte Punkte nicht von eckigen Ecken unterscheiden —
  das Fenster für Verwechslungen muss gar nicht erst geöffnet werden.
