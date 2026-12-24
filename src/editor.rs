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
use std::sync::Arc;

use crate::image::Rgba;
use crate::palette::{far2, seen, Seen};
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
    /// Take in a stretch of a row.
    fn extend(&mut self, x0: usize, x1: usize, y: usize) {
        self.x0 = self.x0.min(x0);
        self.y0 = self.y0.min(y);
        self.x1 = self.x1.max(x1);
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

/// One step of history: what an edit changed, and its name.
///
/// The name is what turns Ctrl+Z from "something happened" into "Undo Merge:
/// this is what comes back".
struct Step {
    name: &'static str,
    /// Stretches of pixels and the label that goes back there. Inside of one
    /// both the old and the new label are the same everywhere, so a step can be
    /// turned around by swapping.
    runs: Vec<(u32, u32, i32)>,
    palette: Vec<Rgba>,
}

/// What the picture was reduced to before anybody changed it. The tracer reads
/// the borders from the pixels of the picture, and those still have the colours
/// from here.
#[derive(Clone, Debug, PartialEq)]
pub struct Origin {
    pub labels: Vec<i32>,
    pub palette: Vec<Rgba>,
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

    origin: Arc<Origin>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Undo depth cap. A step only keeps what it changed, so many of them fit.
    undo_limit: usize,
    /// Bumped every time the label map is rebuilt. The render cache keeps its
    /// outlines by this number, so it knows when they are stale.
    version: u64,
}

/// Which colour takes the place of each one when only `target` may be left:
/// those that look most alike become one, and a small area gives way before a
/// large one. Also says how many went.
pub fn most_alike(palette: &[Rgba], areas: &[usize], target: usize) -> (Vec<i32>, usize) {
    struct Group {
        label: i32,
        seen: Seen,
        area: f32,
    }
    let mut groups: Vec<Group> = areas
        .iter()
        .enumerate()
        .filter(|a| *a.1 > 0)
        .map(|(l, &a)| Group { label: l as i32, seen: seen(palette[l]), area: a as f32 })
        .collect();
    let mut into: Vec<i32> = (0..palette.len() as i32).collect();
    let before = groups.len();
    while groups.len() > target.max(1) {
        let mut best = (f32::MAX, 0, 1);
        for a in 0..groups.len() {
            for b in a + 1..groups.len() {
                let (p, q) = (&groups[a], &groups[b]);
                let cost = far2(&p.seen, &q.seen) * p.area * q.area / (p.area + q.area);
                if cost < best.0 {
                    best = (cost, a, b);
                }
            }
        }
        let (_, a, b) = best;
        let (keep, gone) = if groups[a].area >= groups[b].area { (a, b) } else { (b, a) };
        groups[keep].area += groups[gone].area;
        let (from, to) = (groups[gone].label, groups[keep].label);
        into.iter_mut().filter(|l| **l == from).for_each(|l| *l = to);
        groups.swap_remove(gone);
    }
    (into, before - groups.len())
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
            origin: Arc::new(Origin { labels: q.labels.clone(), palette: q.palette.clone() }),
            undo: Vec::new(),
            redo: Vec::new(),
            undo_limit: 200,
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

    /// What the colours and labels were before the first edit.
    pub fn origin(&self) -> &Arc<Origin> {
        &self.origin
    }

    /// Continue a saved session: its edits are older than this editor.
    pub fn set_origin(&mut self, origin: Origin) {
        if origin.labels.len() == self.labels.len() && origin.palette.len() == self.palette.len() {
            self.origin = Arc::new(origin);
        }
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

    // ------------------------------------------------------- selection ops ----

    /// The selection and everything that touches it.
    pub fn grow(&self, sel: &[u32]) -> Vec<u32> {
        let mut out: Vec<u32> = sel.to_vec();
        for &c in sel {
            out.extend_from_slice(self.neighbours(c));
        }
        out.sort_unstable();
        out.dedup();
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

        self.relabel("Merge", |c, l| if c != NO_COMPONENT && in_sel[c as usize] { label } else { l });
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

        // If no pixel carries any `from` label nothing changes, and there is
        // nothing to undo either.
        let to = |l: i32| map.get(l.max(0) as usize).copied().filter(|&to| l >= 0 && to >= 0).unwrap_or(l);
        self.relabel("Merge colours", |_, l| to(l));
        Ok(())
    }

    /// Make every pixel of these colours transparent, as one undo step. Returns
    /// the number of pixels that changed.
    pub fn remove_labels(&mut self, labels: &[i32]) -> Result<usize, String> {
        let mut gone = vec![false; self.palette.len()];
        for &l in labels {
            *gone.get_mut(l.max(0) as usize).filter(|_| l >= 0).ok_or("this colour does not exist")? = true;
        }
        let hit = |l: i32| l >= 0 && gone[l as usize];
        let name = if labels.len() > 1 { "Remove colours" } else { "Remove colour" };
        Ok(self.relabel(name, |_, l| if hit(l) { -1 } else { l }))
    }

    /// Give a colour another value. The areas stay as they are. `step` puts the
    /// change on the undo stack; leave it out while a colour is still being
    /// picked.
    pub fn recolour(&mut self, label: i32, colour: Rgba, step: bool) {
        if label < 0 || label as usize >= self.palette.len() || self.palette[label as usize] == colour {
            return;
        }
        if step {
            self.keep(Step { name: "Change colour", runs: Vec::new(), palette: self.palette.clone() });
        }
        self.palette[label as usize] = colour;
        self.version = LABEL_VERSION.fetch_add(1, Ordering::Relaxed);
    }

    /// Merge the colours that look most alike until `target` are left, as one
    /// undo step. Returns how many colours went.
    pub fn reduce_to(&mut self, target: usize) -> usize {
        let (into, gone) = most_alike(&self.palette, &self.label_areas(), target);
        if gone > 0 {
            self.relabel("Fewer colours", |_, l| if l >= 0 { into[l as usize] } else { l });
        }
        gone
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
        Ok(self.relabel(name, |c, l| if c != NO_COMPONENT && erase[c as usize] { -1 } else { l }))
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
        let mut deepest = vec![0usize; self.components.len()];
        for (i, &id) in self.comp_of.iter().enumerate() {
            if id != NO_COMPONENT && on_border[id as usize] {
                let d = &mut deepest[id as usize];
                *d = (*d).max(crate::quantize::depth(i % w, i / w, w, h));
            }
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
                        deepest[i as usize],
                    )
            })
            .collect()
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
        let back = self.swap(step);
        self.redo.push(back);
        Some(name)
    }

    /// Put the last undone edit back. Returns its name as well.
    pub fn redo(&mut self) -> Option<&'static str> {
        let step = self.redo.pop()?;
        let name = step.name;
        let back = self.swap(step);
        self.undo.push(back);
        Some(name)
    }

    /// Put back what a step holds. What was there instead is the way back.
    fn swap(&mut self, mut step: Step) -> Step {
        for (from, to, label) in &mut step.runs {
            let part = &mut self.labels[*from as usize..*to as usize];
            let now = part[0];
            part.fill(*label);
            *label = now;
        }
        std::mem::swap(&mut self.palette, &mut step.palette);
        self.rebuild();
        step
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

    /// Give pixels another label: `new` gets the component and the label of
    /// each. This is one undo step, unless nothing changes. Returns the number
    /// of pixels that did.
    fn relabel(&mut self, name: &'static str, new: impl Fn(u32, i32) -> i32) -> usize {
        let (mut runs, mut changed) = (Vec::<(u32, u32, i32)>::new(), 0);
        // The new label of the last stretch.
        let mut last = 0;
        for (i, (l, &c)) in self.labels.iter_mut().zip(&self.comp_of).enumerate() {
            let to = new(c, *l);
            if to == *l {
                continue;
            }
            let i = i as u32;
            match runs.last_mut() {
                Some(r) if r.1 == i && r.2 == *l && last == to => r.1 += 1,
                _ => runs.push((i, i + 1, *l)),
            }
            last = to;
            *l = to;
            changed += 1;
        }
        if changed > 0 {
            self.keep(Step { name, runs, palette: self.palette.clone() });
            self.rebuild();
        }
        changed
    }

    fn keep(&mut self, step: Step) {
        self.undo.push(step);
        if self.undo.len() > self.undo_limit {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    // --------------------------------------------------------------- graphs ----

    /// Recompute components and adjacency from the current label map. They are
    /// numbered in the order of their first pixels.
    fn rebuild(&mut self) {
        self.version = LABEL_VERSION.fetch_add(1, Ordering::Relaxed);
        let (w, h) = (self.width, self.height);
        let found = crate::areas::find(&self.labels, w, h, false, false);
        self.comp_of.clear();
        self.comp_of.resize(self.labels.len(), NO_COMPONENT);
        self.components.clear();
        let mut adj: Vec<Vec<u32>> = vec![Vec::new(); found.size.len()];
        let mut link = |a: u32, b: u32| {
            if a != b {
                for (a, b) in [(a, b), (b, a)] {
                    let list = &mut adj[a as usize];
                    // Along one border the same pair comes again and again.
                    if list.last() != Some(&b) {
                        list.push(b);
                    }
                }
            }
        };
        // The first stretch that can lie above the current one.
        let mut above = 0;
        for (i, (&(a, b), &id)) in found.runs.iter().zip(&found.of).enumerate() {
            let (from, to) = (a as usize, b as usize);
            self.comp_of[from..to].fill(id);
            let (x, y) = (from % w, from / w);
            if id as usize == self.components.len() {
                let area = found.size[id as usize] as usize;
                self.components.push(Component { label: self.labels[from], area, bbox: Bbox::new(x, y) });
            }
            self.components[id as usize].bbox.extend(x, x + to - from - 1, y);
            if x > 0 && i > 0 && found.runs[i - 1].1 == a {
                link(found.of[i - 1], id);
            }
            while found.runs[above].1 as usize + w <= from {
                above += 1;
            }
            for j in above..i {
                if found.runs[j].0 as usize + w >= to {
                    break;
                }
                link(found.of[j], id);
            }
        }
        for list in adj.iter_mut() {
            list.sort_unstable();
            list.dedup();
        }
        self.adjacency = adj;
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

        let one = ed.grow(&[seed]);
        assert_eq!(one.len(), 2, "seed + the field it touches");
        let two = ed.grow(&one);
        assert_eq!(two.len(), 3, "second ring reaches the far red square");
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
        assert!(!ed.undo_name().is_some(), "a no-op must not become undoable");

        // And a merge that does change something still records history.
        ed.merge(&[island], 2).unwrap();
        assert!(ed.undo_name().is_some());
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
        assert!(ed.redo_name().is_some());
        assert!(ed.redo().is_some());
        assert_ne!(ed.labels, before);
        assert!(ed.redo().is_none());
    }

    /// Neighbours and boxes of a noisy map, against a look at every pixel.
    #[test]
    fn the_graph_agrees_with_the_pixels() {
        let (w, h) = (41usize, 23usize);
        let mut seed = 3u32;
        let labels: Vec<i32> = (0..w * h)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as i32 % 4 - 1
            })
            .collect();
        let mut ed = Editor::new(&quantized(labels.clone(), palette(), w, h));
        for round in 0..3 {
            let id = |x: usize, y: usize| ed.component_at(x, y);
            let mut near = vec![std::collections::BTreeSet::new(); ed.components().len()];
            let mut area = vec![0; near.len()];
            for y in 0..h {
                for x in 0..w {
                    let Some(a) = id(x, y) else { continue };
                    area[a as usize] += 1;
                    let b = ed.component(a).unwrap().bbox;
                    assert!(b.x0 <= x && x <= b.x1 && b.y0 <= y && y <= b.y1);
                    for (x2, y2) in [(x + 1, y), (x, y + 1)] {
                        if let Some(b) = id(x2, y2).filter(|&b| b != a) {
                            near[a as usize].insert(b);
                            near[b as usize].insert(a);
                        }
                    }
                }
            }
            for (i, c) in ed.components().iter().enumerate() {
                assert_eq!(c.area, area[i]);
                assert_eq!(ed.neighbours(i as u32), near[i].iter().copied().collect::<Vec<_>>());
            }
            // A merge of many areas at once, taken back and done again.
            let before = ed.labels.clone();
            let some: Vec<u32> = (round..ed.components().len() as u32).step_by(3).collect();
            ed.merge(&some, round as i32).unwrap();
            let after = ed.labels.clone();
            ed.undo();
            assert_eq!(ed.labels, before);
            ed.redo();
            assert_eq!(ed.labels, after);
        }
        while ed.undo().is_some() {}
        assert_eq!(ed.labels, labels);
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
    fn the_field_around_a_round_badge_is_the_background() {
        // It surrounds the badge like a frame, and covers less than half of
        // the picture, but it is thin at the sides and deep in the corners.
        let (w, h) = (60usize, 60usize);
        let labels: Vec<i32> = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f64 - 29.5, (i / w) as f64 - 29.5);
                (x.hypot(y) < 28.0) as i32
            })
            .collect();
        let ed = Editor::new(&quantized(labels, palette(), w, h));
        assert_eq!(ed.border_components(), vec![ed.component_at(0, 0).unwrap()]);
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

    /// Two blocks that touch, and one pixel behind a transparent column.
    fn bordered_labels() -> (Vec<i32>, usize, usize) {
        let (w, h) = (8usize, 3usize);
        let mut labels: Vec<i32> = (0..w * h).map(|i| [0, 0, 0, 1, 1, 1, -1, -1][i % w]).collect();
        labels[w + 7] = 2;
        (labels, w, h)
    }

    /// One pixel of colour 0 inside colour 1, another inside colour 2.
    fn shading_spans_two_surfaces() -> (Vec<i32>, usize, usize) {
        (vec![1, 1, 1, 2, 2, 2, 1, 0, 1, 2, 0, 2, 1, 1, 1, 2, 2, 2], 6, 3)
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

        assert!(ed.undo_name().is_some());
        assert!(ed.undo().is_some());
        assert_eq!(ed.labels, before);
        assert!(
            !ed.undo_name().is_some(),
            "the batch must be a single undo step, not one per pair"
        );
    }

    #[test]
    fn merge_labels_no_op_does_not_grow_the_undo_stack() {
        let (labels, w, h) = bordered_labels();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));

        ed.merge_labels(&[(2, 1)]).unwrap();
        assert!(ed.undo_name().is_some());

        // Nothing carries label 2 any more, so this batch changes no pixel.
        ed.merge_labels(&[(2, 1)]).unwrap();
        assert!(ed.undo().is_some());
        assert!(
            !ed.undo_name().is_some(),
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
        assert!(!ed.undo_name().is_some());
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
        assert_eq!(ed.labels.iter().filter(|&&l| l < 0).count(), 1);
    }

    #[test]
    fn remove_components_rejects_an_empty_or_unknown_selection() {
        let (labels, w, h) = bordered_labels();
        let mut ed = Editor::new(&quantized(labels, palette(), w, h));

        assert!(ed.remove_components(&[]).is_err());
        assert!(ed.remove_components(&[999]).is_err());
        assert!(!ed.undo_name().is_some());
        assert_eq!(
            ed.labels.iter().filter(|&&l| l < 0).count(),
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
    fn several_colours_go_in_one_undo_step() {
        let mut ed = Editor::new(&quantized(vec![0, 1, 2, 0], palette()[..3].to_vec(), 4, 1));
        assert_eq!(ed.remove_labels(&[0, 2]), Ok(3));
        assert_eq!(ed.labels, [-1, 1, -1, -1]);
        assert_eq!(ed.remove_labels(&[0]), Ok(0), "nothing is left of it");
        assert!(ed.remove_labels(&[9]).is_err());
        assert!(ed.remove_labels(&[-1]).is_err());
        assert_eq!((ed.steps(), ed.undo()), (1, Some("Remove colours")));
        assert_eq!(ed.labels, [0, 1, 2, 0]);
    }

    #[test]
    fn a_new_colour_can_be_taken_back_and_the_origin_stays() {
        let mut ed = Editor::new(&quantized(vec![0, 1], palette()[..2].to_vec(), 2, 1));
        let (old, new) = (ed.palette[1], Rgba::new(1, 2, 3, 255));
        let version = ed.version();
        ed.recolour(1, Rgba::new(9, 9, 9, 255), true);
        ed.recolour(1, new, false);
        assert!(ed.version() != version && ed.palette[1] == new);
        assert_eq!(ed.origin().palette[1], old);
        assert_eq!((ed.undo(), ed.palette[1]), (Some("Change colour"), old));
        assert_eq!((ed.redo(), ed.palette[1]), (Some("Change colour"), new));
    }

    #[test]
    fn fewer_colours_merges_the_ones_that_look_alike() {
        let grey = |v| Rgba::new(v, v, v, 255);
        let palette = vec![grey(0), grey(250), grey(255), Rgba::new(250, 0, 0, 255)];
        let mut ed = Editor::new(&quantized(vec![0, 1, 2, 2, 3, -1], palette, 6, 1));
        assert_eq!(ed.reduce_to(3), 1);
        assert_eq!(ed.labels, [0, 2, 2, 2, 3, -1]);
        assert_eq!(ed.reduce_to(3), 0);
        assert_eq!(ed.steps(), 1);
    }
}
