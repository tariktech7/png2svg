# ADR-0001 — Spline statt Polygon (Schneider-Kleinst-Quadrate statt Douglas–Peucker)

**Status:** Angenommen. **Autor:** A1 (`architect`). **Betrifft:** `src/curve.rs`,
`src/trace.rs`, `src/pipeline.rs`. Quelle der Wahrheit: `README.md` §2,
`src/curve.rs` Moduldokumentation.

---

## 1. Kontext

Die erste Fassung der Konturvereinfachung nutzte **Douglas–Peucker**
(`trace.rs::simplify_closed` + `dp`, `trace.rs:290-353`). DP kann per Definition
**nur gerade Segmente** ausgeben. Für eine gekrümmte Kante heißt das: die Kante
wird durch ein Vieleck angenähert.

Konkretes Problem (belegt in `README.md` §2): ein Kreis mit 50 px Radius wird
durch DP zu einem **44-Eck** mit einem Knick von bis zu **22°** zwischen
benachbarten Segmenten. Auf `disc.png` misst `pipeline::analyse` im Polygon-Modus
einen **schlimmsten Knick von 22,122°** (`README.md` §2.3, Tabelle). Das ist
genau die „ganz schlimme Kante", die man sieht — DP glättet nicht, es zeichnet
die Abtastkante nach.

Die Anforderung lautet aber: Kreise sollen **rund** sein (siehe
`--fit spline` als Default, `cli.rs:79`). Glätte muss aus der Geometrie kommen,
nicht aus Punktreduktion.

---

## 2. Entscheidung

Wir ersetzen die Polygon-Vereinfachung durch **Kleinst-Quadrate-kubisches
Bézier-Fitting** nach **Schneider** (Graphics Gems / paper.js `simplify`). Die
Entscheidung ist in `src/curve.rs` als Moduldokumentation festgeschrieben:

> „A polygon simplifier (Douglas–Peucker) can only ever produce straight
> segments, which is why a traced circle looks faceted no matter how the
> tolerance is tuned. Smoothness comes from **least-squares cubic fitting**, not
> from point reduction." (`src/curve.rs:1-7`)

Die Pipeline ist ein **Port der `visioncortex/vtracer`-Spline-Tracer**
(`src/curve.rs:9-34`), nicht neu erfunden. Damit ist die Geometry
**offengelegt und gemessen** (im Gegensatz zu Kittls Blackbox, `README.md` §8).

---

## 3. Konsequenzen

* Eine neue 7-Stufen-Pipeline (`curve.rs::fit_ring`, `src/curve.rs:811-887`):
  `remove_staircase` → `limit_penalties` → `find_corners` → `subdivide_keep_corners`
  → `find_splice_points` → `fit_cubics` (Schneider) → `retract_handles`.
* `pipeline.rs:56-67` verzweigt nach `cfg.fit`: `Spline` →
  `trace_mask_spline` → `curve::fit_ring` → `Ring::Cubic`; `Polygon` (immer noch
  verfügbar für kleine Dateien) → `trace_mask` → DP → `Ring::Polygon`.
* Eigene Metriken zur Beweisführung: `cubic_kink`, `polyline_kink`,
  `count_self_intersections` (`curve.rs:1016-1069`).
* **Messergebnis** (`README.md` §2.3, Tabelle, alle bei 100 % Masken-IoU):
  * `disc.png`: Spline **18** Kurven, schlimmster Knick **1,487°** ← Polygon 44
    Segmente, **22,122°** (Faktor ~15 glatter).
  * `rings.png`: Spline schlimmster Knick **5,353°** ← Polygon **59,295°**.
  * `rounded.png`: Spline **6,569°** ← Polygon **37,502°**.
  * Bei gleicher Pixelgenauigkeit braucht der Spline **weniger** Stützstellen.

---

## 4. Belege (Code-Referenzen)

| Behauptung | Stelle |
|---|---|
| DP liefert nur gerade Segmente | `trace.rs:290-353` (`simplify_closed`, `dp`) |
| Spline-Port aus visioncortex, 7 Stufen | `curve.rs:9-34`, `curve.rs:811-887` |
| Default ist Spline | `cli.rs:79` (`fit: FitMode::Spline`) |
| Verzweigung Spline/Polygon im Batch+Editor | `pipeline.rs:56-67` |
| 44-Eck / 22° für 50-px-Kreis (README) | `README.md` §2, §2.3 |
| Glattheits-Metriken | `curve.rs:1016-1069` |

---

## 5. Alternativen, die verworfen wurden

* **Mehr DP-Segmente / kleineres `--tolerance`:** hilft nicht — das Polygon bleibt
  ein Vieleck; der Knick verschwindet nicht, nur die Segmente werden kürzer.
* **Chaikin-Glättung auf das Polygon** (`trace.rs::chaikin`, `trace.rs:355-372`):
  weicht Ecken ab und ist kein echtes Kurven-Fitting; nur als `--smooth`-Pass für
  den Polygon-Modus vorhanden, nicht als Hauptbackend.
* **Kreis-/Ellipsen-Erkennung als Sonderfall:** nicht generalisierbar auf
  beliebige glatte Kurven (Blätter, Schrift, Logos).
