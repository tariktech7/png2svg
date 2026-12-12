# ADR-0002 — Die Label-Map ist die einzige Editier-Einheit (Komponenten + Adjacency)

**Status:** Angenommen. **Autor:** A1 (`architect`), nachgezogen vom Lead.
**Betrifft:** `src/editor.rs`, `src/server.rs`, `src/web/app.js`.
Quelle der Wahrheit: Moduldokumentation `src/editor.rs:1-11`, Drahtvertrag
`docs/INTERFACES.md` §3.

---

## 1. Kontext

Ausgangslage: `png2svg` erzeugt aus einem Rasterbild eine **Label-Map**
(gefärbte Flächen, `-1` = transparent). Der Editor soll einen Trace
*aufräumen*: der Nutzer zeigt auf eine Stelle und vereint sie mit den
umliegenden Mini-Flächen, wächst Bereiche per Scrollrad, merged Farben und
macht Undo/Redo. Drei naheliegende Designalternativen stehen an:

1. **Auf dem SVG/den fertigen Pfaden editieren** — der Nutzer zieht an
   Bézier-Handles wie in Illustrator.
2. **Auf einer Pixelmaske editieren** — beliebige Pixel an/abwählen.
3. **Auf der Label-Map editieren**, mit der *Komponente* als Einheit.

Der Batch-Pfad (`src/pipeline.rs`) erzeugt SVG **aus der Label-Map**. Jede
Einheit, die nicht die Label-Map ist, erzeugt eine **zweite Quelle der
Wahrheit**: der Editor zeichnet dann etwas anderes, als `png2svg.png`
ausgeben würde, und beide driften auseinander. Genau das soll ausgeschlossen
sein — die Anforderung an den Editor war „der Trace soll so aussehen wie der
Export", nicht „ein separater Vektor-Zeichen-Editor".

## 2. Entscheidung

**Der Editor arbeitet ausschließlich auf der Label-Map.** Geometrie wird
nach *jedem* Edit vom normalen Tracing-Pfad frisch abgeleitet
(`src/editor.rs:8-11`):

> „Everything here works on the label map only. Geometry is re-derived from
> it by the normal tracing pipeline after every edit, so the editor can never
> disagree with what `png2svg` would write out."

### Einheit = Komponente, nicht Farbe

Die Einheit der Auswahl ist die **Komponente**: ein maximaler
4-zusammenhängender Lauf gleicher Labels (`src/editor.rs:44-50`). Zwei
getrennte rote Flecken sind zwei Komponenten, obwohl sie eine Farbe teilen —
denn genau dieses Auseinanderreißen ist das, was einen Trace „messy" macht
(`src/editor.rs:3-7`). Transparente/niemandem gehörende Pixel sind
`NO_COMPONENT = u32::MAX` (`src/editor.rs:17`).

### Adjacency als Brücke

Neben den Komponenten hält der Editor eine **ungerichtete, deduplizierte,
aufsteigend sortierte** Komponenten-Adjazenz (`src/editor.rs:71-72`,
Neuaufbau in `Editor::rebuild`, `src/editor.rs:311+`). Grow/Shrink sind
reine BFS-Schritte über diese Adjazenz:

* `grow` wächst pro Ring eine Nachbarschaftsgeneration; `Expand::FragmentsOnly`
  begrenzt das absorbierte Gebiet auf Komponenten *kleiner als der Seed* —
  so holt man sich die Quantisierungs-Reste ohne den Hintergrund zu
  schlucken (`src/editor.rs:52-60`, `139-176`).
* `shrink` schält pro Ring die Komponenten ab, die einen Nachbarn *außerhalb*
  der Auswahl haben (`src/editor.rs:181-201`).
* `merge` relabelt die Auswahl auf ein Ziel und rebauert Komponenten +
  Adjazenz (`src/editor.rs:237+`).

### Drahtformat — 1 Bit pro Pixel

Die Auswahl überquert die Leitung als **gepackte 1-Bit-Maske, MSB zuerst,
Stride `ceil(w/8)`, Base64** — `src/server.rs:96-112`, Test
`selection_mask_packs_msb_first_with_a_ceil_stride` (`server.rs:857-882`),
Client-Gegenstück `bitAt`/`stride = (w+7)>>3` in `src/web/app.js:29-30,
181-218`. Der Vertrag ist **auf beiden Seiten getestet**; eine Änderung an
Bitordnung oder Stride bricht sofort sichtbar einen der beiden Tests.

## 3. Konsequenzen

* **Deterministische Tests:** Grow/Shrink/Merge/Split/Undo/Redo haben
  Unit-Tests auf echten Label-Maps (`editor.rs:474-643`), u. a.
  `adjacency_stays_symmetric_after_merge` (Symmetrie der Adjazenz nach
  Merge) und `merge_into_the_same_colour_is_a_no_op`.
* **Undo-Tiefe 64** (`editor.rs:76-78, 93`) — Label-Maps sind ~1 Byte/Pixel,
  64 Schritte sind weit mehr, als jemand erreicht.
* **Kein Undo-Schritt bei sinnlosem Merge:** Merge auf die bereits
  vorhandene Farbe ist ein No-Op und erzeugt **keinen** Undo-Schritt, sonst
  wirkt Ctrl+Z kaputt.
* **Der Editor kann nie vom Export abweichen** — er hat gar keine eigene
  Geometrie.

## 4. Belege (Code-Referenzen)

| Behauptung | Stelle |
|---|---|
| „works on the label map only" | `editor.rs:1-11` |
| Komponente = maximaler 4-Lauf | `editor.rs:3-7, 44-50` |
| `NO_COMPONENT = u32::MAX` | `editor.rs:17` |
| Adjacency dedupliziert/aufsteigend | `editor.rs:71-72`, Rebuild `editor.rs:311+` |
| Grow mit `Expand::{Touching,FragmentsOnly}` | `editor.rs:52-60, 139-176` |
| Shrink schält äußere Ringe | `editor.rs:181-201` |
| Merge relabelt + rebuild | `editor.rs:237+` |
| Maske 1 Bit, MSB, `ceil(w/8)`, Base64 | `server.rs:96-112`, Test `server.rs:857-882` |
| Client-Bitordnung identisch | `app.js:29-30, 181-218` |
| Tests inkl. Adjacency-Symmetrie | `editor.rs` (Testmodul, ab ~470) |

## 5. Verworfene Alternativen

* **Editieren der SVG-Pfade (Bézier-Handles):** mächtig, aber ein zweites
  Geometrie-Modell — Batch und Editor driften auseinander, und der
  „Aufräumen eines Traces"-Anwendungsfall (große Fläche + Mini-Fragmente
  vereinen) ist damit *nicht* ausdrückbar.
* **Freie Pixelmaske-Edierung:** erlaubt keine „merge these two red patches"
  -Semantik ohne eine darauf aufgesetzte Komponentenschicht — also die
  gleiche Architektur, nur mit mehr Kaputmachen.
* **Farbe statt Komponente als Einheit:** zwei getrennte Flecken derselben
  Farbe wären nicht trennbar; genau das soll der Editor können.
