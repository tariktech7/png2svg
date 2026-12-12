//! Interactive region editing on top of the quantised label map.
//!
//! The unit of editing is the **component**: a maximal 4-connected run of
//! pixels that share one palette entry. Components, not palette entries, are
//! what a user points at — two separate red patches are two components even
//! though they are one colour, and cleaning up a messy trace means merging a
//! big region together with the small fragments around it.
//!
//! Everything here works on the label map only. Geometry is re-derived from it
//! by the normal tracing pipeline after every edit, so the editor can never
//! disagree with what `png2svg` would write out.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::image::Rgba;
use crate::quantize::{frame_like, Quantized};

/// Hands out label-map versions. One counter for the process, so two editors —
/// a new image, a second window — can never get the same number and fool a
/// render cache into reusing outlines of a different picture.
static LABEL_VERSION: AtomicU64 = AtomicU64::new(1);

/// No component: a transparent pixel, or a pixel no component claimed.
pub const NO_COMPONENT: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bbox {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

impl Bbox {
    fn new(x: usize, y: usize) -> Self {
        Bbox {
            x0: x,
            y0: y,
            x1: x,
            y1: y,
        }
    }
    fn extend(&mut self, x: usize, y: usize) {
        self.x0 = self.x0.min(x);
        self.y0 = self.y0.min(y);
        self.x1 = self.x1.max(x);
        self.y1 = self.y1.max(y);
    }
}

/// One maximal 4-connected run of equal labels.
#[derive(Clone, Debug)]
pub struct Component {
    pub label: i32,
    pub area: usize,
    pub bbox: Bbox,
}

/// One step of history: the label map as it was before an edit, plus the name
/// of what the edit did.
///
/// The name is what turns Ctrl+Z from "something happened" into "Undo Merge:
/// this is what comes back". It costs eight bytes per step and saves the user
/// from guessing.
#[derive(Clone)]
pub struct Step {
    pub name: &'static str,
    pub labels: Vec<i32>,
}

/// How a wheel/click gesture should expand the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expand {
    /// Every component that touches the selection.
    Touching,
    /// Only components smaller than the seed — the little fragments left over
    /// from quantisation noise, which is what makes a trace look messy.
    FragmentsOnly,
}

pub struct Editor {
    pub width: usize,
    pub height: usize,
    pub palette: Vec<Rgba>,
    /// Palette index per pixel; -1 means transparent.
    pub labels: Vec<i32>,
    /// Component id per pixel, or [`NO_COMPONENT`].
    comp_of: Vec<u32>,
    components: Vec<Component>,
    /// Undirected component adjacency, deduplicated and ascending.
    adjacency: Vec<Vec<u32>>,

    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Undo depth cap. Label maps are one byte-ish per pixel, so a deep stack
    /// on a large image adds up; 64 steps is far more than anyone reaches.
    undo_limit: usize,
    /// Bumped every time the label map is rebuilt. The render cache keeps its
    /// outlines by this number, so it knows when they are stale.
    version: u64,
}

impl Editor {
    pub fn new(q: &Quantized) -> Self {
        let mut ed = Editor {
            width: q.width,
            height: q.height,
            palette: q.palette.clone(),
            labels: q.labels.clone(),
            comp_of: Vec::new(),
            components: Vec::new(),
            adjacency: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            undo_limit: 64,
            version: 0,
        };
        ed.rebuild();
        ed
    }

    /// Moves with every rebuild of the label map, and stays put while only the
    /// curve settings change. The render cache keys on it.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn components(&self) -> &[Component] {
        &self.components
    }

    pub fn component(&self, id: u32) -> Option<&Component> {
        self.components.get(id as usize)
    }

    pub fn neighbours(&self, id: u32) -> &[u32] {
        self.adjacency
            .get(id as usize)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// The component covering a pixel, if any.
    pub fn component_at(&self, x: usize, y: usize) -> Option<u32> {
        if x >= self.width || y >= self.height {
            return None;
        }
        match self.comp_of[y * self.width + x] {
            NO_COMPONENT => None,
            id => Some(id),
        }
    }

    /// Every component that uses a given palette entry.
    pub fn components_with_label(&self, label: i32) -> Vec<u32> {
        (0..self.components.len() as u32)
            .filter(|&i| self.components[i as usize].label == label)
            .collect()
    }

    /// Every component with `label` that has at least one pixel inside the
    /// image-space circle centered on (`cx`, `cy`). The returned list contains
    /// whole components so later merge operations preserve connected regions.
    pub fn components_with_label_in_circle(
        &self,
        label: i32,
        cx: f64,
        cy: f64,
        radius: f64,
    ) -> Vec<u32> {
        if !cx.is_finite() || !cy.is_finite() || !radius.is_finite() || radius < 0.0 {
            return Vec::new();
        }
        let x0 = (cx - radius - 0.5).floor().max(0.0) as usize;
        let y0 = (cy - radius - 0.5).floor().max(0.0) as usize;
        let x1 = (cx + radius + 0.5).ceil().min(self.width.saturating_sub(1) as f64) as usize;
        let y1 = (cy + radius + 0.5).ceil().min(self.height.saturating_sub(1) as f64) as usize;
        if self.width == 0 || self.height == 0 || x0 > x1 || y0 > y1 {
            return Vec::new();
        }

        let radius2 = radius * radius;
        let mut found = vec![false; self.components.len()];
        for y in y0..=y1 {
            let dy = y as f64 + 0.5 - cy;
            for x in x0..=x1 {
                let dx = x as f64 + 0.5 - cx;
                if dx * dx + dy * dy > radius2 {
                    continue;
                }
                let id = self.comp_of[y * self.width + x];
                if id != NO_COMPONENT
                    && self.components[id as usize].label == label
                {
                    found[id as usize] = true;
                }
            }
        }
        found
            .into_iter()
            .enumerate()
            .filter_map(|(id, yes)| yes.then_some(id as u32))
            .collect()
    }

    // ------------------------------------------------------- selection ops ----

    /// Grow a selection outward by `rings` adjacency hops.
    ///
    /// `max_area` bounds what may be absorbed: with `Expand::FragmentsOnly`
    /// the walk stops at anything bigger than the seed, which is how a user
    /// picks up the small leftover fragments around a region without also
    /// swallowing the background.
    pub fn grow(&self, sel: &[u32], rings: usize, mode: Expand, seed_area: usize) -> Vec<u32> {
        let mut in_sel = vec![false; self.components.len()];
        let mut out: Vec<u32> = Vec::new();
        for &c in sel {
            if (c as usize) < in_sel.len() && !in_sel[c as usize] {
                in_sel[c as usize] = true;
                out.push(c);
            }
        }
        let max_area = match mode {
            Expand::Touching => None,
            Expand::FragmentsOnly => Some(seed_area),
        };

        let mut frontier = out.clone();
        for _ in 0..rings {
            let mut added: Vec<u32> = Vec::new();
            for &c in &frontier {
                for &n in self.neighbours(c) {
                    if in_sel[n as usize] {
                        continue;
                    }
                    if let Some(limit) = max_area {
                        if self.components[n as usize].area > limit {
                            continue;
                        }
                    }
                    in_sel[n as usize] = true;
                    added.push(n);
                }
            }
            if added.is_empty() {
                break;
            }
            out.extend_from_slice(&added);
            frontier = added;
        }
        out.sort_unstable();
        out
    }

    /// Which areas the selection closes in completely.
    ///
    /// A click selects one area, but a big field almost always carries small
    /// islands inside it: specks from anti-aliasing, a stray pixel of another
    /// colour, a bit of dirt. They are separate components even though they sit
    /// inside the field, so they stay unselected and the user has to click each
    /// one. This returns every unselected component that the selection blocks
    /// off from the image edge: the fill below walks the *unselected* pixels in
    /// from the border, and whatever it cannot reach is enclosed.
    pub fn holes_inside(&self, sel: &[u32]) -> Vec<u32> {
        let (w, h) = (self.width, self.height);
        if w == 0 || h == 0 || sel.is_empty() {
            return Vec::new();
        }
        let mut in_sel = vec![false; self.components.len()];
        for &c in sel {
            if (c as usize) < in_sel.len() {
                in_sel[c as usize] = true;
            }
        }

        // Flood fill the unselected pixels in from every edge pixel.
        let mut reached = vec![false; w * h];
        let mut stack: Vec<usize> = Vec::new();
        {
            let seed = |i: usize, stack: &mut Vec<usize>, reached: &mut Vec<bool>| {
                let id = self.comp_of[i];
                if !reached[i] && (id == NO_COMPONENT || !in_sel[id as usize]) {
                    reached[i] = true;
                    stack.push(i);
                }
            };
            for x in 0..w {
                seed(x, &mut stack, &mut reached);
                seed((h - 1) * w + x, &mut stack, &mut reached);
            }
            for y in 0..h {
                seed(y * w, &mut stack, &mut reached);
                seed(y * w + w - 1, &mut stack, &mut reached);
            }
        }
        while let Some(p) = stack.pop() {
            let (x, y) = (p % w, p / w);
            let visit = |nx: usize, ny: usize, stack: &mut Vec<usize>, reached: &mut Vec<bool>| {
                    let q = ny * w + nx;
                    if reached[q] {
                        return;
                    }
                    let id = self.comp_of[q];
                    if id != NO_COMPONENT && in_sel[id as usize] {
                        return;
                    }
                    reached[q] = true;
                    stack.push(q);
                };
            if x > 0 {
                visit(x - 1, y, &mut stack, &mut reached);
            }
            if x + 1 < w {
                visit(x + 1, y, &mut stack, &mut reached);
            }
            if y > 0 {
                visit(x, y - 1, &mut stack, &mut reached);
            }
            if y + 1 < h {
                visit(x, y + 1, &mut stack, &mut reached);
            }
        }

        // Everything the fill never saw sits behind the selection.
        let mut hole = vec![false; self.components.len()];
        for (i, &r) in reached.iter().enumerate() {
            if r {
                continue;
            }
            let id = self.comp_of[i];
            if id != NO_COMPONENT && !in_sel[id as usize] {
                hole[id as usize] = true;
            }
        }
        (0..hole.len() as u32)
            .filter(|&i| hole[i as usize])
            .collect()
    }

    /// Edge-Fix: which components would one absorb-step take in next?
    ///
    /// The selection's frontier components are grouped by palette colour and
    /// the winning colour is the one with the **smallest total area over all
    /// its components in the image** — blurry edges quantise into many tiny
    /// colours packed into a small space, and those are what a user wants to
    /// clean up first; the large background fields are reached last.
    ///
    /// Sort order of the candidate colours, weakest first (the winner is the
    /// minimum): 1. total colour area ascending, 2. distance of the colour's
    /// nearest frontier component to `focus` (cursor or seed centre)
    /// ascending, 3. lower label index — so the order is fully deterministic.
    /// Returns every frontier component of the winning colour, ascending.
    pub fn edge_fix_frontier(&self, sel: &[u32], focus: Option<(f64, f64)>) -> Vec<u32> {
        let mut in_sel = vec![false; self.components.len()];
        for &c in sel {
            if (c as usize) < in_sel.len() {
                in_sel[c as usize] = true;
            }
        }

        // Total area per palette colour across the whole image.
        let mut label_area = vec![0usize; self.palette.len()];
        for c in &self.components {
            if c.label >= 0 && (c.label as usize) < label_area.len() {
                label_area[c.label as usize] += c.area;
            }
        }

        // Frontier candidates: unselected components touching the selection,
        // grouped by colour.
        let mut per_label: Vec<Vec<u32>> = vec![Vec::new(); self.palette.len()];
        for (i, _) in self.components.iter().enumerate() {
            if in_sel[i] {
                continue;
            }
            if !self.neighbours(i as u32).iter().any(|&n| {
                (n as usize) < in_sel.len() && in_sel[n as usize]
            }) {
                continue;
            }
            let label = self.components[i].label;
            if label >= 0 && (label as usize) < per_label.len() {
                per_label[label as usize].push(i as u32);
            }
        }

        // Winner: smallest colour area, then nearest to focus, then lowest
        // label index.
        let mut best: Option<(usize, f64, i32)> = None;
        for (label, comps) in per_label.iter().enumerate() {
            if comps.is_empty() {
                continue;
            }
            let dist = match focus {
                Some((fx, fy)) => comps
                    .iter()
                    .map(|&c| {
                        let b = &self.components[c as usize].bbox;
                        let cx = (b.x0 + b.x1) as f64 / 2.0;
                        let cy = (b.y0 + b.y1) as f64 / 2.0;
                        (cx - fx).hypot(cy - fy)
                    })
                    .fold(f64::INFINITY, f64::min),
                None => 0.0,
            };
            let key = (label_area[label], dist, label as i32);
            if best.map_or(true, |b| key < b) {
                best = Some(key);
            }
        }

        match best {
            Some((_, _, label)) => {
                let mut out = per_label[label as usize].clone();
                out.sort_unstable();
                out
            }
            None => Vec::new(),
        }
    }

    /// Shrink a selection by peeling `rings` layers off its outside.
    pub fn shrink(&self, sel: &[u32], rings: usize) -> Vec<u32> {
        let mut keep = vec![false; self.components.len()];
        for &c in sel {
            if (c as usize) < keep.len() {
                keep[c as usize] = true;
            }
        }
        for _ in 0..rings {
            let mut peel: Vec<usize> = Vec::new();
            for (i, &k) in keep.iter().enumerate() {
                if k && self.adjacency[i].iter().any(|&n| !keep[n as usize]) {
                    peel.push(i);
                }
            }
            if peel.is_empty() {
                break; // already down to a single closed blob
            }
            for i in peel {
                keep[i] = false;
            }
        }
        (0..self.components.len())
            .filter(|&i| keep[i])
            .map(|i| i as u32)
            .collect()
    }

    /// The full transitive closure of the selection through adjacency.
    pub fn touching_closure(&self, sel: &[u32]) -> Vec<u32> {
        let mut seen = vec![false; self.components.len()];
        let mut stack: Vec<u32> = Vec::new();
        let mut out: Vec<u32> = Vec::new();
        for &c in sel {
            if (c as usize) < seen.len() && !seen[c as usize] {
                seen[c as usize] = true;
                stack.push(c);
                out.push(c);
            }
        }
        while let Some(c) = stack.pop() {
            for &n in self.neighbours(c) {
                if !seen[n as usize] {
                    seen[n as usize] = true;
                    stack.push(n);
                    out.push(n);
                }
            }
        }
        out.sort_unstable();
        out
    }

    // -------------------------------------------------------------- editing ----

    /// Re-label every pixel of the selected components and rebuild the graph.
    pub fn merge(&mut self, sel: &[u32], label: i32) -> Result<(), String> {
        if sel.is_empty() {
            return Err("nothing is selected".to_string());
        }
        if label < 0 || label as usize >= self.palette.len() {
            return Err(format!("label {} is not in the palette", label));
        }

        let mut in_sel = vec![false; self.components.len()];
        for &c in sel {
            if c as usize >= in_sel.len() {
                return Err(format!("component {} does not exist", c));
            }
            in_sel[c as usize] = true;
        }

        // Merging a single area into the colour it already has changes
        // nothing. Returning early keeps a no-op off the undo stack, where it
        // would make Ctrl+Z look broken.
        if sel.iter().all(|&c| self.components[c as usize].label == label) {
            return Ok(());
        }

        self.push_undo("Merge");
        for (i, &ci) in self.comp_of.iter().enumerate() {
            if ci != NO_COMPONENT && in_sel[ci as usize] {
                self.labels[i] = label;
            }
        }
        self.rebuild();
        Ok(())
    }

    /// Merge several palette entries in one go: every pixel of `from` becomes
    /// `to`, for each `(from, to)` pair.
    ///
    /// The whole batch is **one** undo step. "Keep the 8 biggest of 32" would
    /// otherwise be 24 separate Ctrl+Z presses, which is not what the user
    /// means by undoing one action.
    ///
    /// A label may not appear as both a `from` and a `to`: a chain
    /// (`a -> b`, `b -> c`) would silently resolve against the stale map and
    /// land `a` on the wrong colour. Sequential merges must be separate calls.
    pub fn merge_labels(&mut self, pairs: &[(i32, i32)]) -> Result<(), String> {
        if pairs.is_empty() {
            return Err("no colour pairs to merge".to_string());
        }

        let n = self.palette.len();
        let mut map = vec![-1i32; n];
        let mut is_from = vec![false; n];
        let mut is_to = vec![false; n];

        for &(from, to) in pairs {
            if from < 0 || from as usize >= n {
                return Err(format!("label {} is not in the palette", from));
            }
            if to < 0 || to as usize >= n {
                return Err(format!("label {} is not in the palette", to));
            }
            if from == to {
                return Err(format!("cannot merge label {} into itself", from));
            }
            if is_from[from as usize] {
                return Err(format!("label {} is merged twice in one batch", from));
            }
            is_from[from as usize] = true;
            is_to[to as usize] = true;
        }

        // Reject chains only after every pair has been seen, so the check does
        // not depend on the order the pairs arrive in.
        for i in 0..n {
            if is_from[i] && is_to[i] {
                return Err(format!(
                    "label {} is both a source and a target; merge chains need separate steps",
                    i
                ));
            }
        }
        for &(from, to) in pairs {
            map[from as usize] = to;
        }

        // If no pixel carries any `from` label there is nothing to relabel.
        // A no-op must not push undo: Ctrl+Z would then appear to do nothing.
        let touches_pixels = self
            .labels
            .iter()
            .any(|&l| l >= 0 && (l as usize) < n && map[l as usize] >= 0);
        if !touches_pixels {
            return Ok(());
        }

        self.push_undo("Merge colours");
        for l in self.labels.iter_mut() {
            if *l >= 0 && (*l as usize) < n {
                let to = map[*l as usize];
                if to >= 0 {
                    *l = to;
                }
            }
        }
        self.rebuild();
        Ok(())
    }

    /// Make every pixel of `label` transparent. Returns the number of pixels
    /// that changed, so a caller can refuse a no-op instead of re-rendering the
    /// whole document for nothing.
    ///
    /// This is deliberately **not** a merge: there is no target colour, and the
    /// palette entry keeps its slot because labels are the index the whole
    /// editor uses. `pipeline::build_layers_from` skips `label < 0`, so the
    /// removed colour leaves the SVG by itself.
    pub fn remove_label(&mut self, label: i32) -> Result<usize, String> {
        if label < 0 || label as usize >= self.palette.len() {
            return Err(format!("label {} is not in the palette", label));
        }
        let changed = self.labels.iter().filter(|&&l| l == label).count();
        if changed == 0 {
            return Ok(0);
        }
        self.push_undo("Remove colour");
        for l in self.labels.iter_mut() {
            if *l == label {
                *l = -1;
            }
        }
        self.rebuild();
        Ok(changed)
    }

    /// Make the listed components transparent and leave the rest of their
    /// colour untouched. Returns the number of pixels that changed.
    ///
    /// This is what "remove this area" means when the same colour also appears
    /// in the subject: a label-wide removal would punch holes into the part the
    /// user wants to keep.
    pub fn remove_components(&mut self, comps: &[u32]) -> Result<usize, String> {
        self.remove_components_named(comps, "Remove area")
    }

    /// The same, with the name the history should show. "Remove background"
    /// and "Remove area" are the same edit but not the same thing to undo.
    pub fn remove_components_named(
        &mut self,
        comps: &[u32],
        name: &'static str,
    ) -> Result<usize, String> {
        if comps.is_empty() {
            return Err("nothing is selected".to_string());
        }
        let mut erase = vec![false; self.components.len()];
        for &c in comps {
            if c as usize >= erase.len() {
                return Err(format!("component {} does not exist", c));
            }
            erase[c as usize] = true;
        }
        let changed = self
            .comp_of
            .iter()
            .filter(|&&ci| ci != NO_COMPONENT && erase[ci as usize])
            .count();
        if changed == 0 {
            return Ok(0);
        }
        self.push_undo(name);
        for (i, &ci) in self.comp_of.iter().enumerate() {
            if ci != NO_COMPONENT && erase[ci as usize] {
                self.labels[i] = -1;
            }
        }
        self.rebuild();
        Ok(changed)
    }

    /// Every component with at least one pixel on the image border.
    ///
    /// This is the deterministic stand-in for "the background": it reaches the
    /// edge of the picture, while the subject is enclosed by it. It is a rule,
    /// not a model, so the result is predictable and undoable.
    ///
    /// A frame or an outline around the picture touches the edge as well, but it
    /// is part of the drawing, so it stays (see [`frame_like`]).
    pub fn border_components(&self) -> Vec<u32> {
        let (w, h) = (self.width, self.height);
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let mut on_border = vec![false; self.components.len()];
        let mut mark = |x: usize, y: usize| {
            if let Some(id) = self.component_at(x, y) {
                on_border[id as usize] = true;
            }
        };
        for x in 0..w {
            mark(x, 0);
            mark(x, h - 1);
        }
        for y in 0..h {
            mark(0, y);
            mark(w - 1, y);
        }
        (0..on_border.len() as u32)
            .filter(|&i| {
                let c = &self.components[i as usize];
                on_border[i as usize]
                    && !frame_like(
                        c.area,
                        c.bbox.x1 - c.bbox.x0 + 1,
                        c.bbox.y1 - c.bbox.y0 + 1,
                        w,
                        h,
                    )
            })
            .collect()
    }

    /// How many pixels are transparent right now.
    pub fn transparent_pixels(&self) -> usize {
        self.labels.iter().filter(|&&l| l < 0).count()
    }

    /// Keep only the colours flagged in `kept`, folding every other **component**
    /// into one of them. One undo step for the whole fold.
    ///
    /// Folding per component rather than per label is what makes a shading tone
    /// land on the surface it shades. One palette entry can cover both the gi
    /// and the skin (the quantiser does not know about surfaces), and the gi
    /// half must become orange while the skin half must become skin. A
    /// label-wide merge can only pick one of the two, which is how orange
    /// streaks end up painted across Goku's face.
    ///
    /// The parent is the kept colour this component shares the longest border
    /// with — the surface it is embedded in — because a thin shading line or a
    /// leftover fragment is nearly always enclosed by what it belongs to.
    /// Colour distance only breaks ties, and is the fallback for a component
    /// that touches no kept colour at all.
    ///
    /// A component that already carries a kept colour is left alone, and a fold
    /// that would change nothing does not push an undo step.
    pub fn fold_to(&mut self, kept: &[bool]) -> Result<(), String> {
        let n = self.palette.len();
        if kept.len() != n {
            return Err(format!(
                "kept mask has {} entries, palette has {}",
                kept.len(),
                n
            ));
        }
        if !kept.iter().any(|&k| k) {
            return Err("at least one colour has to be kept".to_string());
        }

        // Shared pixel edges per component pair. `merge` relabels whole
        // components, so this is the only place the per-component border
        // lengths exist; `label_border_pixels` would sum every component of a
        // colour together and lose exactly the distinction we need.
        let mut border: std::collections::HashMap<(u32, u32), usize> =
            std::collections::HashMap::new();
        let (w, h) = (self.width, self.height);
        for y in 0..h {
            for x in 0..w {
                let p = y * w + x;
                let a = self.comp_of[p];
                if a == NO_COMPONENT {
                    continue;
                }
                let mut edge = |b: u32| {
                    if b == NO_COMPONENT || b == a {
                        return;
                    }
                    let key = if a < b { (a, b) } else { (b, a) };
                    *border.entry(key).or_insert(0) += 1;
                };
                if x + 1 < w {
                    edge(self.comp_of[p + 1]);
                }
                if y + 1 < h {
                    edge(self.comp_of[p + w]);
                }
            }
        }

        // Decide the target of every component first, then apply in one pass so
        // a component can never be judged against a half-folded map.
        let mut target: Vec<i32> = vec![-1; self.components.len()];
        let mut changed = false;
        for (c, comp) in self.components.iter().enumerate() {
            if comp.label < 0 || comp.label as usize >= n {
                continue;
            }
            if kept[comp.label as usize] {
                continue;
            }
            let mut best: Option<(i32, usize)> = None;
            for &other in &self.adjacency[c] {
                let ol = self.components[other as usize].label;
                if ol < 0 || ol as usize >= n || !kept[ol as usize] {
                    continue;
                }
                let key = if (c as u32) < other {
                    (c as u32, other)
                } else {
                    (other, c as u32)
                };
                let shared = border.get(&key).copied().unwrap_or(0);
                let better = match best {
                    None => true,
                    Some((bl, bs)) => {
                        shared > bs
                            || (shared == bs
                                && crate::image::lab_distance(
                                    self.palette[comp.label as usize],
                                    self.palette[ol as usize],
                                )
                                .total_cmp(&crate::image::lab_distance(
                                    self.palette[comp.label as usize],
                                    self.palette[bl as usize],
                                ))
                                .is_lt())
                    }
                };
                if better {
                    best = Some((ol, shared));
                }
            }
            // Touches nothing that survives (an island of a removed colour in
            // a sea of removed colours): fall back to the nearest kept colour.
            let pick = match best {
                Some((l, _)) => l,
                None => (0..n)
                    .filter(|&k| kept[k])
                    .min_by(|&a, &b| {
                        crate::image::lab_distance(
                            self.palette[comp.label as usize],
                            self.palette[a],
                        )
                        .total_cmp(&crate::image::lab_distance(
                            self.palette[comp.label as usize],
                            self.palette[b],
                        ))
                        .then(a.cmp(&b))
                    })
                    .map(|k| k as i32)
                    .unwrap_or(-1),
            };
            if pick >= 0 && pick != comp.label {
                target[c] = pick;
                changed = true;
            }
        }
        if !changed {
            return Ok(());
        }

        self.push_undo("Fold colours");
        for (i, &ci) in self.comp_of.iter().enumerate() {
            if ci != NO_COMPONENT {
                let t = target[ci as usize];
                if t >= 0 {
                    self.labels[i] = t;
                }
            }
        }
        self.rebuild();
        Ok(())
    }

    /// For every colour that touches `label`, how many 4-connected pixel edges
    /// they share. Sorted by count descending, then label ascending.
    ///
    /// Transparent neighbours (`label < 0`) are skipped: transparency is not a
    /// colour and cannot be a merge target.
    pub fn label_border_pixels(&self, label: i32) -> Vec<(i32, usize)> {
        let n = self.palette.len();
        if label < 0 || label as usize >= n {
            return Vec::new();
        }
        let (w, h) = (self.width, self.height);
        let mut counts = vec![0usize; n];
        // Right and down only, so every shared edge is visited exactly once.
        // Both endpoints are examined: a pixel of `label` may sit on either
        // side of the edge, and a directional scan would miss half the border.
        for y in 0..h {
            for x in 0..w {
                let p = y * w + x;
                if x + 1 < w {
                    Self::count_border_edge(self.labels[p], self.labels[p + 1], label, &mut counts);
                }
                if y + 1 < h {
                    Self::count_border_edge(self.labels[p], self.labels[p + w], label, &mut counts);
                }
            }
        }

        let mut out: Vec<(i32, usize)> = counts
            .iter()
            .enumerate()
            .filter(|(_, &c)| c > 0)
            .map(|(i, &c)| (i as i32, c))
            .collect();
        out.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        out
    }

    /// One 4-connected edge between two labels: if `label` is one endpoint and
    /// the other endpoint is a different, real colour, count it for that
    /// colour. Transparent (`< 0`) neighbours are ignored.
    fn count_border_edge(a: i32, b: i32, label: i32, counts: &mut [usize]) {
        let other = if a == label && b != label {
            b
        } else if b == label && a != label {
            a
        } else {
            return;
        };
        if other >= 0 && (other as usize) < counts.len() {
            counts[other as usize] += 1;
        }
    }

    /// Total pixel count per palette entry. `0` means the colour has been
    /// merged away and no longer appears anywhere in the image.
    pub fn label_areas(&self) -> Vec<usize> {
        let mut areas = vec![0usize; self.palette.len()];
        for &l in &self.labels {
            if l >= 0 && (l as usize) < areas.len() {
                areas[l as usize] += 1;
            }
        }
        areas
    }

    /// Take back the last edit. Returns its name, so the window can say what
    /// came back instead of just "Undone".
    pub fn undo(&mut self) -> Option<&'static str> {
        let step = self.undo.pop()?;
        let name = step.name;
        let now = std::mem::replace(&mut self.labels, step.labels);
        self.redo.push(Step {
            name,
            labels: now,
        });
        self.rebuild();
        Some(name)
    }

    /// Put the last undone edit back. Returns its name as well.
    pub fn redo(&mut self) -> Option<&'static str> {
        let step = self.redo.pop()?;
        let name = step.name;
        let now = std::mem::replace(&mut self.labels, step.labels);
        self.undo.push(Step {
            name,
            labels: now,
        });
        self.rebuild();
        Some(name)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// What Ctrl+Z would take back, without doing it.
    pub fn undo_name(&self) -> Option<&'static str> {
        self.undo.last().map(|s| s.name)
    }

    /// What Ctrl+Shift+Z would put back, without doing it.
    pub fn redo_name(&self) -> Option<&'static str> {
        self.redo.last().map(|s| s.name)
    }

    /// How many edits are on the undo stack. A rebuild throws away exactly
    /// these, and the window asks before that happens.
    pub fn steps(&self) -> usize {
        self.undo.len()
    }

    fn push_undo(&mut self, name: &'static str) {
        self.undo.push(Step {
            name,
            labels: self.labels.clone(),
        });
        if self.undo.len() > self.undo_limit {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    // --------------------------------------------------------------- graphs ----

    /// Recompute components and adjacency from the current label map.
    ///
    /// O(pixels). A merge can only ever join regions, but recomputing from
    /// scratch keeps the code trivially correct and costs milliseconds at the
    /// sizes this tool handles.
    fn rebuild(&mut self) {
        self.version = LABEL_VERSION.fetch_add(1, Ordering::Relaxed);
        let n = self.labels.len();
        self.comp_of = vec![NO_COMPONENT; n];
        self.components.clear();
        self.adjacency.clear();

        let (w, h) = (self.width, self.height);
        // Iterative flood fill: an explicit stack, because a recursive one
        // would blow up on a large flat region.
        let mut stack: Vec<usize> = Vec::new();
        for start in 0..n {
            if self.comp_of[start] != NO_COMPONENT || self.labels[start] < 0 {
                continue;
            }
            let id = self.components.len() as u32;
            let label = self.labels[start];
            let (sx, sy) = (start % w, start / w);
            let mut comp = Component {
                label,
                area: 0,
                bbox: Bbox::new(sx, sy),
            };

            stack.clear();
            stack.push(start);
            self.comp_of[start] = id;
            while let Some(p) = stack.pop() {
                let (x, y) = (p % w, p / w);
                comp.area += 1;
                comp.bbox.extend(x, y);
                let mut visit = |nx: usize, ny: usize, stack: &mut Vec<usize>| {
                    let q = ny * w + nx;
                    if self.comp_of[q] == NO_COMPONENT && self.labels[q] == label {
                        self.comp_of[q] = id;
                        stack.push(q);
                    }
                };
                if x > 0 {
                    visit(x - 1, y, &mut stack);
                }
                if x + 1 < w {
                    visit(x + 1, y, &mut stack);
                }
                if y > 0 {
                    visit(x, y - 1, &mut stack);
                }
                if y + 1 < h {
                    visit(x, y + 1, &mut stack);
                }
            }
            self.components.push(comp);
        }

        // Adjacency: look right and down only, so each pair is seen once.
        let count = self.components.len();
        let mut adj: Vec<Vec<u32>> = vec![Vec::new(); count];
        let link = |a: u32, b: u32, adj: &mut Vec<Vec<u32>>| {
            if a == b {
                return;
            }
            if !adj[a as usize].contains(&b) {
                adj[a as usize].push(b);
            }
            if !adj[b as usize].contains(&a) {
                adj[b as usize].push(a);
            }
        };
        for y in 0..h {
            for x in 0..w {
                let p = y * w + x;
                let a = self.comp_of[p];
                if a == NO_COMPONENT {
                    continue;
                }
                if x + 1 < w {
                    let b = self.comp_of[p + 1];
                    if b != NO_COMPONENT {
                        link(a, b, &mut adj);
                    }
                }
                if y + 1 < h {
                    let b = self.comp_of[p + w];
                    if b != NO_COMPONENT {
                        link(a, b, &mut adj);
                    }
                }
            }
        }
        for list in adj.iter_mut() {
            list.sort_unstable();
        }
        self.adjacency = adj;
    }

    // ----------------------------------------------------------- rendering ----

    /// The label map painted with the palette. Transparent pixels stay
    /// transparent, and the editor draws a checkerboard behind them.
    /// Plain label→colour raster. The serve route renders through
    /// `Session::render_raster`; this one stays for direct/batch callers.
    #[allow(dead_code)]
    pub fn render_image(&self) -> Vec<Rgba> {
        self.labels
            .iter()
            .map(|&l| {
                if l < 0 {
                    Rgba {
                        r: 0,
                        g: 0,
                        b: 0,
                        a: 0,
                    }
                } else {
                    self.palette[l as usize]
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quantize::{Mode, Options as QOptions};

    /// Build a Quantized directly: the editor only needs the label map.
    fn quantized(labels: Vec<i32>, palette: Vec<Rgba>, w: usize, h: usize) -> Quantized {
        Quantized {
            palette,
            labels,
            width: w,
            height: h,
        }
    }

    fn palette() -> Vec<Rgba> {
        vec![
            Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            },
            Rgba {
                r: 255,
                g: 0,
                b: 0,
                a: 255,
            },
            Rgba {
                r: 0,
                g: 0,
                b: 255,
                a: 255,
            },
        ]
    }

    /// Two separate red squares in a blue field: three components, and the
    /// blue field touches both red squares but they do not touch each other.
    #[test]
    fn splits_into_components_and_links_adjacency() {
        let (w, h) = (7usize, 3usize);
        let mut labels = vec![2i32; w * h];
        labels[1 * w + 1] = 1;
        labels[1 * w + 5] = 1;
        let ed = Editor::new(&quantized(labels, palette(), w, h));

        assert_eq!(ed.components().len(), 3, "blue field + two red squares");
        let a = ed.component_at(1, 1).unwrap();
        let b = ed.component_at(5, 1).unwrap();
        let field = ed.component_at(0, 0).unwrap();
        assert_ne!(a, b);
        assert!(ed.neighbours(a).contains(&field));
        assert!(!ed.neighbours(a).contains(&b), "red squares are not adjacent");
        assert_eq!(ed.component(a).unwrap().area, 1);
        assert_eq!(ed.component(field).unwrap().area, w * h - 2);
    }

    /// Growing by one ring picks up the blue field; growing by two changes
    /// nothing more, because everything reachable is already in.
    #[test]
    fn grow_walks_adjacency_rings() {
        let (w, h) = (7usize, 3usize);
        let mut labels = vec![2i32; w * h];
        labels[1 * w + 1] = 1;
        labels[1 * w + 5] = 1;
        let ed = Editor::new(&quantized(labels, palette(), w, h));
        let seed = ed.component_at(1, 1).unwrap();
        let area = ed.component(seed).unwrap().area;

        let one = ed.grow(&[seed], 1, Expand::Touching, area);
        assert_eq!(one.len(), 2, "seed + the field it touches");
        let two = ed.grow(&[seed], 2, Expand::Touching, area);
        assert_eq!(two.len(), 3, "second ring reaches the far red square");
    }

    #[test]
    fn circular_colour_selection_returns_whole_matching_components_only() {
        let (w, h) = (7usize, 3usize);
        let mut labels = vec![2i32; w * h];
        labels[w + 1] = 1;
        labels[w + 5] = 1;
        let ed = Editor::new(&quantized(labels, palette(), w, h));
        let first = ed.component_at(1, 1).unwrap();
        let second = ed.component_at(5, 1).unwrap();
        let background = ed.component_at(0, 0).unwrap();

        assert_eq!(ed.components_with_label_in_circle(1, 1.5, 1.5, 0.6), vec![first]);
        assert_eq!(
            ed.components_with_label_in_circle(1, 1.5, 1.5, 4.0),
            vec![first, second]
        );
        assert!(!ed
            .components_with_label_in_circle(1, 1.5, 1.5, 4.0)
            .contains(&background));
        assert!(ed
            .components_with_label_in_circle(1, f64::NAN, 1.5, 4.0)
            .is_empty());
    }

    /// `FragmentsOnly` must refuse to absorb anything bigger than the seed —
    /// that is what keeps the background out of a fragment cleanup.
    #[test]
    fn fragments_only_stops_at_large_regions() {
        let (w, h) = (7usize, 3usize);
        let mut labels = vec![2i32; w * h];
        labels[1 * w + 1] = 1;
        labels[1 * w + 5] = 1;
        let ed = Editor::new(&quantized(labels, palette(), w, h));
        let seed = ed.component_at(1, 1).unwrap();

        let grown = ed.grow(&[seed], 4, Expand::FragmentsOnly, 1);
        assert_eq!(
            grown,
            vec![seed],
            "a 1 px seed must not swallow the 19 px background"
        );
    }

    /// Shrinking peels the outermost ring, leaving the interior.
    #[test]
    fn shrink_peels_the_outside_ring() {
        let (w, h) = (7usize, 3usize);
        let mut labels = vec![2i32; w * h];
        labels[1 * w + 1] = 1;
        labels[1 * w + 5] = 1;
        let ed = Editor::new(&quantized(labels, palette(), w, h));
        let field = ed.component_at(0, 0).unwrap();
        let a = ed.component_at(1, 1).unwrap();

        // The field touches the second island, which is outside the selection,
        // so it is the outer ring and gets peeled first.
        let shrunk = ed.shrink(&[field, a], 1);
        assert_eq!(shrunk, vec![a]);
        assert!(ed.shrink(&[a], 1).is_empty(), "the last island peels away");

        // Selecting everything peels nothing: no component has a neighbour
        // outside the selection.
        let b = ed.component_at(5, 1).unwrap();
        assert_eq!(ed.shrink(&[field, a, b], 1).len(), 3);
    }

    /// Edge-Fix absorbs the frontier colour with the smallest total area
    /// first, regardless of how near the big fields are.
    #[test]
    fn edge_fix_picks_the_smallest_frontier_colour_first() {
        let (w, h) = (9usize, 3usize);
        let mut labels = vec![0i32; w * h];
        labels[1 * w + 2] = 1; // 1-px island of colour 1
        for x in 5..8 {
            labels[1 * w + x] = 2; // 3-px island of colour 2
        }
        let ed = Editor::new(&quantized(labels, palette(), w, h));
        let seed = ed.component_at(0, 0).unwrap();
        let small = ed.component_at(2, 1).unwrap();
        let big = ed.component_at(5, 1).unwrap();
        assert_ne!(small, big);

        // One absorb step takes the 1-px colour, never the 3-px one.
        assert_eq!(ed.edge_fix_frontier(&[seed], None), vec![small]);

        // With a focus the winner can only change on an area tie; a strict
        // area order ignores it.
        assert_eq!(ed.edge_fix_frontier(&[seed], Some((5.0, 1.0))), vec![small]);

        // After absorbing the small colour the 3-px one is next.
        assert_eq!(ed.edge_fix_frontier(&[seed, small], None), vec![big]);

        // Everything selected -> no frontier, nothing to absorb.
        let all: Vec<u32> = (0..ed.components().len() as u32).collect();
        assert!(ed.edge_fix_frontier(&all, None).is_empty());
        assert!(ed.edge_fix_frontier(&[], None).is_empty());
    }

    /// Merging re-labels every pixel of the selection and collapses the
    /// components into one.
    #[test]
    fn merge_relabels_and_rebuilds() {
        let (w, h) = (7usize, 3usize);
        let mut labels = vec![2i32; w * h];
        labels[1 * w + 1] = 1;
        labels[1 * w + 5] = 1;
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));

        // Merge the first island into the field's colour. The field is what
        // separates the two islands, so afterwards there is one big blob plus
        // the untouched island.
        let a = ed.component_at(1, 1).unwrap();
        let field = ed.component_at(0, 0).unwrap();
        ed.merge(&[a, field], 2).unwrap();

        assert_eq!(ed.components().len(), 2, "merged blob + the far island");
        let merged = ed.component_at(1, 1).unwrap();
        assert_eq!(merged, ed.component_at(0, 0).unwrap());
        assert_eq!(ed.component(merged).unwrap().label, 2);
        assert_eq!(ed.component(merged).unwrap().area, w * h - 1);
        assert_eq!(ed.component_at(5, 1).unwrap(), ed.components().len() as u32 - 1);
    }

    /// Merging an area into the colour it already has must not push an undo
    /// entry: otherwise Ctrl+Z appears to do nothing, which reads as a bug.
    #[test]
    fn merge_into_the_same_colour_is_a_no_op() {
        let (w, h) = (7usize, 3usize);
        let mut labels = vec![2i32; w * h];
        labels[1 * w + 1] = 1;
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));

        let island = ed.component_at(1, 1).unwrap();
        assert_eq!(ed.component(island).unwrap().label, 1);
        let before = ed.labels.clone();

        ed.merge(&[island], 1).unwrap();
        assert_eq!(ed.labels, before, "the label map should be untouched");
        assert!(!ed.can_undo(), "a no-op must not become undoable");

        // And a merge that does change something still records history.
        ed.merge(&[island], 2).unwrap();
        assert!(ed.can_undo());
        assert_eq!(ed.components().len(), 1);
    }

    /// Undo restores the exact label map, and redo re-applies it.
    #[test]
    fn undo_and_redo_round_trip() {
        let (w, h) = (7usize, 3usize);
        let mut labels = vec![2i32; w * h];
        labels[1 * w + 1] = 1;
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));
        let before = ed.labels.clone();

        let a = ed.component_at(1, 1).unwrap();
        let field = ed.component_at(0, 0).unwrap();
        ed.merge(&[a, field], 1).unwrap();
        assert_ne!(ed.labels, before);

        assert!(ed.undo().is_some());
        assert_eq!(ed.labels, before);
        assert!(ed.can_redo());
        assert!(ed.redo().is_some());
        assert_ne!(ed.labels, before);
        assert!(ed.redo().is_none());
    }

    /// Every step carries the name of the edit, so the window can say what
    /// Ctrl+Z would take back before the user presses it.
    #[test]
    fn history_steps_carry_their_name() {
        let (w, h) = (7usize, 3usize);
        let mut labels = vec![2i32; w * h];
        labels[1 * w + 1] = 1;
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));
        let a = ed.component_at(1, 1).unwrap();
        ed.merge(&[a], 2).unwrap();

        assert_eq!(ed.undo_name(), Some("Merge"));
        assert_eq!(ed.steps(), 1);
        assert_eq!(ed.undo(), Some("Merge"));
        assert_eq!(ed.steps(), 0);
        assert_eq!(ed.undo_name(), None);
        assert_eq!(ed.redo_name(), Some("Merge"));
        assert_eq!(ed.redo(), Some("Merge"));
        assert_eq!(ed.steps(), 1);
    }

    /// "Remove background" and "Remove area" are the same edit but not the
    /// same thing to undo, so the name comes from the caller.
    #[test]
    fn a_named_removal_keeps_its_own_name() {
        let (w, h) = (5usize, 5usize);
        let mut labels = vec![0i32; w * h];
        for y in 1..4 {
            for x in 1..4 {
                labels[y * w + x] = 1;
            }
        }
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));
        let field = ed.component_at(0, 0).unwrap();
        ed.remove_components_named(&[field], "Remove background")
            .unwrap();
        assert_eq!(ed.undo_name(), Some("Remove background"));

        let inner = ed.component_at(2, 2).unwrap();
        ed.remove_components(&[inner]).unwrap();
        assert_eq!(ed.undo_name(), Some("Remove area"));
        assert_eq!(ed.steps(), 2);
    }

    /// A merge that empties a palette entry must not leave a dangling
    /// component, and the adjacency lists must stay symmetric.
    #[test]
    fn adjacency_stays_symmetric_after_merge() {
        let (w, h) = (5usize, 5usize);
        let mut labels = vec![0i32; w * h];
        for y in 1..4 {
            for x in 1..4 {
                labels[y * w + x] = 1;
            }
        }
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));
        let inner = ed.component_at(2, 2).unwrap();
        let outer = ed.component_at(0, 0).unwrap();
        ed.merge(&[inner, outer], 0).unwrap();

        assert_eq!(ed.components().len(), 1);
        for id in 0..ed.components().len() as u32 {
            for &n in ed.neighbours(id) {
                assert!(
                    ed.neighbours(n).contains(&id),
                    "adjacency {id} -> {n} is not symmetric"
                );
            }
        }
    }

    /// The editor draws its highlight from `component_at`, so that mapping has
    /// to be exact: every pixel of the selected area, and nothing else.
    #[test]
    fn selection_covers_exactly_the_selected_area() {
        let (w, h) = (5usize, 5usize);
        let mut labels = vec![0i32; w * h];
        for y in 1..4 {
            for x in 1..4 {
                labels[y * w + x] = 1;
            }
        }
        let ed = Editor::new(&quantized(labels, palette(), w, h));
        let inner = ed.component_at(2, 2).unwrap();
        let sel = [inner];

        for y in 0..h {
            for x in 0..w {
                let marked = ed
                    .component_at(x, y)
                    .map(|c| sel.contains(&c))
                    .unwrap_or(false);
                let expected = (1..4).contains(&x) && (1..4).contains(&y);
                assert_eq!(marked, expected, "pixel ({x},{y})");
            }
        }
    }

    /// A click selects the field, not the specks inside it. "Select holes"
    /// reaches those, and leaves anything that still touches the edge alone.
    /// A frame around the picture is not the background, so it stays too.
    #[test]
    fn border_components_keeps_a_frame() {
        let (w, h) = (9usize, 7usize);
        let mut labels = vec![0i32; w * h];
        for x in 0..w {
            labels[x] = 1;
            labels[(h - 1) * w + x] = 1;
        }
        for y in 0..h {
            labels[y * w] = 1;
            labels[y * w + w - 1] = 1;
        }
        for y in 2..5 {
            for x in 2..7 {
                labels[y * w + x] = 2;
            }
        }
        let ed = Editor::new(&quantized(labels, palette(), w, h));
        assert!(
            ed.border_components().is_empty(),
            "the frame is not the background"
        );
    }
    #[test]
    fn holes_inside_finds_the_islands_a_field_encloses() {
        let (w, h) = (9usize, 5usize);
        let mut labels = vec![2i32; w * h];
        for y in 1..4 {
            for x in 1..8 {
                labels[y * w + x] = 0;
            }
        }
        // Two specks inside the black field.
        labels[2 * w + 2] = 1;
        labels[2 * w + 6] = 1;
        // A channel of the background colour that cuts through the field from
        // the top edge to the bottom edge: it sits inside the field but still
        // reaches the border, so it is no hole.
        for y in 0..4 {
            labels[y * w + 4] = 2;
        }
        let ed = Editor::new(&quantized(labels, palette(), w, h));
        let left = ed.component_at(1, 1).unwrap();
        let right = ed.component_at(7, 1).unwrap();
        assert_ne!(left, right, "the channel splits the field in two");

        let holes = ed.holes_inside(&[left]);
        assert_eq!(holes.len(), 1, "only the speck on the left side");
        let speck = ed.component(holes[0]).unwrap();
        assert_eq!(speck.label, 1);
        assert_eq!((speck.bbox.x0, speck.bbox.y0), (2, 2));

        // Both specks once the whole field is selected - and never the channel.
        let holes = ed.holes_inside(&[left, right]);
        assert_eq!(holes.len(), 2, "one speck per half");

        // A speck encloses nothing, and an empty selection asks for nothing.
        assert!(ed.holes_inside(&[ed.component_at(2, 2).unwrap()]).is_empty());
        assert!(ed.holes_inside(&[]).is_empty());
    }

    /// The same picture without a frame: the field is the background and goes.
    #[test]
    fn border_components_takes_a_plain_background() {
        let (w, h) = (9usize, 7usize);
        let mut labels = vec![0i32; w * h];
        for y in 2..5 {
            for x in 2..7 {
                labels[y * w + x] = 1;
            }
        }
        let ed = Editor::new(&quantized(labels, palette(), w, h));
        assert_eq!(ed.border_components().len(), 1);
        assert_eq!(ed.border_components()[0], ed.component_at(0, 0).unwrap());
    }

    /// End-to-end: quantise a real image, then edit it.
    #[test]
    fn works_on_a_quantised_image() {
        use crate::image::{Image, Rgba};
        let (w, h) = (16usize, 16usize);
        let mut img = Image::blank(w, h);
        for y in 0..h {
            for x in 0..w {
                let c = if (4..12).contains(&x) && (4..12).contains(&y) {
                    Rgba {
                        r: 255,
                        g: 0,
                        b: 0,
                        a: 255,
                    }
                } else {
                    Rgba {
                        r: 255,
                        g: 255,
                        b: 255,
                        a: 255,
                    }
                };
                img.set(x, y, c);
            }
        }
        let q = crate::quantize::quantize(
            &img,
            &QOptions {
                mode: Mode::Color,
                colors: 4,
                alpha_threshold: 8,
                bw_threshold: 128.0,
                fg: None,
                kmeans_iterations: 4,
                ..QOptions::default()
            },
        );
        let ed = Editor::new(&q);
        assert_eq!(ed.components().len(), 2, "inner square + background");
        let inner = ed.component_at(8, 8).unwrap();
        assert_eq!(ed.component(inner).unwrap().area, 64);
    }

    /// 8x3: colour 0 fills x 0..3, colour 1 fills x 3..6 (so they share three
    /// vertical edges), and one isolated pixel of colour 2 sits at (7,1) with
    /// a transparent column separating it from colour 1.
    fn bordered_labels() -> (Vec<i32>, usize, usize) {
        let (w, h) = (8usize, 3usize);
        let mut labels = vec![-1i32; w * h];
        for y in 0..h {
            for x in 0..3 {
                labels[y * w + x] = 0;
            }
            for x in 3..6 {
                labels[y * w + x] = 1;
            }
        }
        labels[w + 7] = 2;
        (labels, w, h)
    }

    #[test]
    fn label_border_pixels_reports_the_shared_edge_only() {
        let (labels, w, h) = bordered_labels();
        let ed = Editor::new(&quantized(labels, palette(), w, h));

        // Three rows, one shared vertical edge each — and it is reported from
        // both sides, not just from the colour that happens to be on the left.
        assert_eq!(ed.label_border_pixels(0), vec![(1, 3)]);
        assert_eq!(ed.label_border_pixels(1), vec![(0, 3)]);
        assert!(
            ed.label_border_pixels(2).is_empty(),
            "the isolated colour touches nothing"
        );
        assert!(ed.label_border_pixels(9).is_empty(), "no such palette entry");
    }

    #[test]
    fn label_areas_counts_every_pixel() {
        let (labels, w, h) = bordered_labels();
        let ed = Editor::new(&quantized(labels, palette(), w, h));
        assert_eq!(ed.label_areas(), vec![9, 9, 1]);
    }

    #[test]
    fn merge_labels_merges_a_batch_in_one_undo_step() {
        let (labels, w, h) = bordered_labels();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));
        let before = ed.labels.clone();

        ed.merge_labels(&[(0, 1), (2, 1)]).unwrap();
        assert_eq!(ed.label_areas(), vec![0, 19, 0]);
        assert_eq!(
            ed.components().len(),
            2,
            "the two blocks are one blob now; the isolated pixel stays separate"
        );

        assert!(ed.can_undo());
        assert!(ed.undo().is_some());
        assert_eq!(ed.labels, before);
        assert!(
            !ed.can_undo(),
            "the batch must be a single undo step, not one per pair"
        );
    }

    #[test]
    fn merge_labels_no_op_does_not_grow_the_undo_stack() {
        let (labels, w, h) = bordered_labels();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));

        ed.merge_labels(&[(2, 1)]).unwrap();
        assert!(ed.can_undo());

        // Nothing carries label 2 any more, so this batch changes no pixel.
        ed.merge_labels(&[(2, 1)]).unwrap();
        assert!(ed.undo().is_some());
        assert!(
            !ed.can_undo(),
            "an empty batch must not push an undo step"
        );
    }

    #[test]
    fn merge_labels_rejects_bad_batches_without_touching_pixels() {
        let (labels, w, h) = bordered_labels();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));
        let before = ed.labels.clone();

        assert!(ed.merge_labels(&[]).is_err(), "empty batch");
        assert!(ed.merge_labels(&[(0, 9)]).is_err(), "target out of range");
        assert!(ed.merge_labels(&[(-1, 1)]).is_err(), "source out of range");
        assert!(ed.merge_labels(&[(1, 1)]).is_err(), "self merge");
        assert!(
            ed.merge_labels(&[(0, 1), (1, 2)]).is_err(),
            "a chain in one batch must be rejected"
        );

        assert_eq!(ed.labels, before, "a rejected batch must not edit pixels");
        assert!(!ed.can_undo());
    }

    /// Red field | blue field, with one black pixel embedded in each. The two
    /// black pixels are one palette entry but two components, which is exactly
    /// the case a label-wide merge cannot get right: it has to send both to the
    /// same colour, so one of the two surfaces turns black.
    fn shading_spans_two_surfaces() -> (Vec<i32>, usize, usize) {
        let (w, h) = (6usize, 3usize);
        let mut labels = vec![
            1, 1, 1, 2, 2, 2, //
            1, 0, 1, 2, 0, 2, //
            1, 1, 1, 2, 2, 2,
        ];
        labels.truncate(w * h);
        (labels, w, h)
    }

    #[test]
    fn fold_to_splits_a_shading_colour_between_the_surfaces_it_sits_on() {
        let (labels, w, h) = shading_spans_two_surfaces();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));

        // Keep red (1) and blue (2); black (0) has only 2 px and gets folded.
        let kept = [false, true, true];
        ed.fold_to(&kept).unwrap();

        // The black pixel at (1,1) sits in red, the one at (4,1) sits in blue.
        assert_eq!(ed.labels[1 * w + 1], 1, "shading inside red must become red");
        assert_eq!(ed.labels[1 * w + 4], 2, "shading inside blue must become blue");
        assert!(
            !ed.labels.contains(&0),
            "the folded colour must not survive anywhere"
        );
        assert_eq!(
            ed.label_areas()[1],
            9,
            "red keeps its 8 px plus the shading pixel"
        );
        assert_eq!(ed.label_areas()[2], 9);
    }

    #[test]
    fn fold_to_is_a_single_undo_step() {
        let (labels, w, h) = shading_spans_two_surfaces();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));
        let before = ed.labels.clone();

        ed.fold_to(&[false, true, true]).unwrap();
        assert!(ed.can_undo(), "the fold has to be undoable");
        assert!(ed.undo().is_some(), "undo must report that it changed something");
        assert_eq!(ed.labels, before, "one undo must restore the whole fold");
        assert!(!ed.can_undo(), "and must not leave a second step behind");
    }

    #[test]
    fn fold_to_that_changes_nothing_does_not_push_undo() {
        let (labels, w, h) = shading_spans_two_surfaces();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));

        // Every colour is kept, so there is nothing to fold.
        ed.fold_to(&[true, true, true]).unwrap();
        assert!(
            !ed.can_undo(),
            "a no-op fold must not push an undo step (Ctrl+Z would look broken)"
        );
    }

    #[test]
    fn remove_label_makes_the_colour_transparent_in_one_undo_step() {
        let (labels, w, h) = bordered_labels();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));
        let before = ed.labels.clone();

        assert_eq!(ed.remove_label(1).unwrap(), 9, "the blue block is 9 px");
        assert_eq!(ed.label_areas(), vec![9, 0, 1]);
        assert!(
            !ed.labels.contains(&1),
            "no pixel may keep the removed label"
        );
        assert_eq!(ed.transparent_pixels(), 5 + 9);
        assert_eq!(
            ed.components().len(),
            2,
            "the removed block is gone; the transparent column is not an area"
        );

        assert!(ed.undo().is_some(), "removal has to be undoable");
        assert_eq!(ed.labels, before);
        assert!(!ed.can_undo(), "one removal is one undo step");
    }

    #[test]
    fn remove_label_refuses_a_second_removal_and_bad_labels() {
        let (labels, w, h) = bordered_labels();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));
        assert_eq!((ed.width, ed.height), (w, h));

        assert_eq!(ed.remove_label(2).unwrap(), 1);
        assert_eq!(ed.remove_label(2).unwrap(), 0, "nothing left to remove");

        assert!(ed.undo().is_some());
        assert_eq!(
            ed.remove_label(9),
            Err("label 9 is not in the palette".to_string())
        );
        assert_eq!(
            ed.remove_label(-1),
            Err("label -1 is not in the palette".to_string())
        );
        assert!(!ed.can_undo(), "a rejected label must not push undo");
    }

    #[test]
    fn remove_components_leaves_the_rest_of_the_colour_alone() {
        let (labels, w, h) = shading_spans_two_surfaces();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));
        let one = ed.component_at(1, 1).unwrap();
        let other = ed.component_at(4, 1).unwrap();
        assert_eq!(ed.component(one).unwrap().label, 0);
        assert_eq!(ed.component(other).unwrap().label, 0);

        assert_eq!(ed.remove_components(&[one]).unwrap(), 1);
        assert_eq!(ed.labels[1 * w + 1], -1, "the selected pixel is gone");
        assert_eq!(
            ed.labels[1 * w + 4],
            0,
            "the other pixel of the same colour must survive"
        );
        assert_eq!(ed.label_areas()[0], 1);
        assert_eq!(ed.transparent_pixels(), 1);
    }

    #[test]
    fn remove_components_rejects_an_empty_or_unknown_selection() {
        let (labels, w, h) = bordered_labels();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));

        assert!(ed.remove_components(&[]).is_err());
        assert!(ed.remove_components(&[999]).is_err());
        assert!(!ed.can_undo());
        assert_eq!(
            ed.transparent_pixels(),
            5,
            "the transparent column was already there and must not be counted twice"
        );
    }

    #[test]
    fn border_components_are_the_areas_that_reach_the_edge() {
        let (w, h) = (5usize, 5usize);
        let mut labels = vec![0i32; w * h];
        for y in 1..4 {
            for x in 1..4 {
                labels[y * w + x] = 1;
            }
        }
        labels[2 * w + 2] = 2; // an island in the middle of the island
        let ed = Editor::new(&quantized(labels, palette(), w, h));

        let border = ed.border_components();
        assert_eq!(border.len(), 1, "only the outer field touches the edge");
        assert_eq!(ed.component(border[0]).unwrap().label, 0);

        // A fully transparent border has no background to remove.
        let empty = Editor::new(&quantized(vec![-1; w * h], palette(), w, h));
        assert!(empty.border_components().is_empty());
    }

    #[test]
    fn fold_to_rejects_an_empty_or_mismatched_kept_mask() {
        let (labels, w, h) = shading_spans_two_surfaces();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));
        let before = ed.labels.clone();

        assert!(ed.fold_to(&[false, false, false]).is_err(), "nothing kept");
        assert!(ed.fold_to(&[true, true]).is_err(), "mask too short");
        assert_eq!(ed.labels, before);
        assert!(!ed.can_undo());
    }

    #[test]
    fn fold_to_falls_back_to_the_nearest_colour_when_nothing_is_touched() {
        // A lone grey island in a sea of a colour that is itself folded away:
        // it touches no kept colour, so only colour distance can decide.
        let (w, h) = (3usize, 3usize);
        let labels = vec![
            0, 0, 0, //
            0, 1, 0, //
            0, 0, 0,
        ];
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));

        // Keep only black (0); red (1) has no kept neighbour to sit on.
        ed.fold_to(&[true, false, false]).unwrap();
        assert_eq!(ed.label_areas()[1], 0, "the red island must be gone");
        assert_eq!(ed.label_areas()[0], w * h);
    }
}
