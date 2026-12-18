//! Colours and areas: picking them, and what can be done with them.
//!
//! One thing is picked at a time, either colours or areas. Both work the same
//! way everywhere: a click picks one, Ctrl+click adds or takes away, Shift+click
//! in the palette takes everything in between. The actions stand right under the
//! palette and, as a small bar, on the picture.

use super::*;
use crate::image::{parse_color, Rgba};
use crate::palette::{closest, far2, seen};

/// A colour being changed, while its window is open.
pub(super) struct Recolour {
    label: i32,
    before: Rgba,
    now: egui::ecolor::Hsva,
    hex: String,
    /// The undo step exists already.
    stepped: bool,
}

/// The colours in use and how many pixels each has, in the order shown.
#[derive(Default)]
pub(super) struct Swatches {
    key: Option<(u64, bool)>,
    pub list: Vec<(i32, usize)>,
    pub total: usize,
}

pub(super) fn paint_of(c: Rgba) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

/// Black or white, whichever can be read on this colour.
pub(super) fn ink_on(c: Rgba) -> egui::Color32 {
    if c.luma() > 140.0 { egui::Color32::from_gray(20) } else { egui::Color32::WHITE }
}

/// Greys from dark to light, then the colours around the wheel: shades of one
/// colour stand next to each other, which is where merging needs them.
fn by_look(c: Rgba) -> (u8, i32) {
    let [l, a, b] = seen(c);
    let light = (l * 1000.0) as i32;
    if a.hypot(b) < 0.05 {
        return (0, light);
    }
    let turn = (b.atan2(a) + std::f32::consts::PI) / std::f32::consts::TAU;
    (1 + ((turn * 12.0 + 0.5) as u8 % 12), light)
}

impl EditorApp {
    pub(super) fn swatches(&mut self) -> &Swatches {
        if let Some(ed) = &self.editor {
            let key = Some((ed.version(), self.sort_by_size));
            if self.swatches.key != key {
                let areas = ed.label_areas();
                let mut list: Vec<(i32, usize)> =
                    areas.iter().enumerate().filter(|a| *a.1 > 0).map(|(l, &a)| (l as i32, a)).collect();
                if self.sort_by_size {
                    list.sort_by_key(|&(l, a)| (std::cmp::Reverse(a), l));
                } else {
                    list.sort_by_key(|&(l, _)| (by_look(ed.palette[l as usize]), l));
                }
                let total = list.iter().map(|s| s.1).sum();
                self.swatches = Swatches { key, list, total };
            }
        } else {
            self.swatches = Swatches::default();
        }
        &self.swatches
    }

    pub(super) fn used_colours(&mut self) -> usize {
        self.swatches().list.len()
    }

    pub(super) fn colour_of(&self, label: i32) -> Rgba {
        self.editor.as_ref().and_then(|e| e.palette.get(label.max(0) as usize).copied()).unwrap_or(Rgba::TRANSPARENT)
    }

    // ------------------------------------------------------------- picking ----

    pub(super) fn nothing_picked(&self) -> bool {
        self.colours.is_empty() && self.selection.is_empty()
    }

    pub(super) fn clear_picks(&mut self) {
        self.colours.clear();
        self.selection.clear();
        self.growth.clear();
        self.into = None;
        self.anchor = None;
    }

    /// Pick a colour. `add` adds it or takes it away again, `span` takes
    /// everything between the last one and this one, in palette order.
    pub(super) fn pick_colour(&mut self, label: i32, add: bool, span: bool) {
        self.selection.clear();
        self.growth.clear();
        self.into = None;
        if span {
            let order: Vec<i32> = self.swatches().list.iter().map(|s| s.0).collect();
            let place = |l: i32| order.iter().position(|&o| o == l);
            if let (Some(a), Some(b)) = (self.anchor.and_then(place), place(label)) {
                if !add {
                    self.colours.clear();
                }
                for &l in &order[a.min(b)..=a.max(b)] {
                    if !self.colours.contains(&l) {
                        self.colours.push(l);
                    }
                }
                return;
            }
        }
        self.anchor = Some(label);
        let at = self.colours.iter().position(|&l| l == label);
        match at {
            Some(i) if add => drop(self.colours.remove(i)),
            // A click on the only one lets go of it.
            Some(_) if self.colours.len() == 1 => self.colours.clear(),
            None if add => self.colours.push(label),
            _ => self.colours = vec![label],
        }
    }

    pub(super) fn pick_area(&mut self, id: u32, add: bool) {
        self.colours.clear();
        self.growth.clear();
        self.into = None;
        match self.selection.binary_search(&id) {
            Ok(i) if add => drop(self.selection.remove(i)),
            Ok(_) if self.selection.len() == 1 => self.selection.clear(),
            Err(i) if add => self.selection.insert(i, id),
            _ => self.selection = vec![id],
        }
    }

    /// A click on the picture, in pixels of the label map.
    pub(super) fn pick_at(&mut self, x: usize, y: usize, add: bool) {
        let Some(ed) = &self.editor else { return };
        let Some(id) = ed.component_at(x, y) else {
            if !add {
                self.clear_picks();
            }
            return;
        };
        match self.tool {
            Tool::Colour => {
                let label = ed.component(id).map_or(-1, |c| c.label);
                self.pick_colour(label, add, false);
            }
            Tool::Area => self.pick_area(id, add),
        }
    }

    /// Every area that lies completely inside a box on the picture.
    pub(super) fn pick_box(&mut self, from: (f32, f32), to: (f32, f32), add: bool) {
        let Some(ed) = &self.editor else { return };
        let (x0, x1) = (from.0.min(to.0), from.0.max(to.0));
        let (y0, y1) = (from.1.min(to.1), from.1.max(to.1));
        let inside = |b: &crate::editor::Bbox| {
            b.x0 as f32 >= x0 - 0.5 && b.y0 as f32 >= y0 - 0.5 && b.x1 as f32 <= x1 && b.y1 as f32 <= y1
        };
        let found = ed.components().iter().enumerate().filter(|(_, c)| inside(&c.bbox)).map(|(i, _)| i as u32);
        let found: Vec<u32> = found.collect();
        self.colours.clear();
        self.growth.clear();
        self.into = None;
        if !add {
            self.selection.clear();
        }
        self.selection.extend(found);
        self.selection.sort_unstable();
        self.selection.dedup();
    }

    pub(super) fn pick_all(&mut self) {
        let all = self.swatches().list.iter().map(|s| s.0).collect();
        self.clear_picks();
        self.colours = all;
    }

    pub(super) fn invert(&mut self) {
        let picked = std::mem::take(&mut self.colours);
        self.into = None;
        self.colours = self.swatches().list.iter().map(|s| s.0).filter(|l| !picked.contains(l)).collect();
    }

    /// Add the one colour that looks most like those picked already.
    pub(super) fn pick_similar(&mut self) {
        let picked: Vec<_> = self.colours.iter().map(|&l| seen(self.colour_of(l))).collect();
        let others: Vec<i32> =
            self.swatches().list.clone().iter().map(|s| s.0).filter(|l| !self.colours.contains(l)).collect();
        let next = others
            .into_iter()
            .map(|l| (closest(&seen(self.colour_of(l)), &picked).1, l))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, label)) = next {
            self.colours.push(label);
            self.into = None;
        }
    }

    /// From areas to the whole colours they belong to.
    fn pick_their_colours(&mut self) {
        let Some(ed) = &self.editor else { return };
        let mut labels: Vec<i32> = Vec::new();
        for label in self.selection.iter().filter_map(|&c| ed.component(c)).map(|c| c.label) {
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
        self.clear_picks();
        self.colours = labels;
    }

    /// Wheel with Shift, and the Grow button: take what touches the picked
    /// areas, or give the last ring back.
    pub(super) fn grow(&mut self, more: bool) {
        let Some(ed) = &self.editor else { return };
        if self.selection.is_empty() {
            return;
        }
        if more {
            let grown = ed.grow(&self.selection);
            if grown.len() > self.selection.len() {
                self.growth.push(std::mem::replace(&mut self.selection, grown));
            }
        } else if let Some(before) = self.growth.pop() {
            self.selection = before;
        }
    }

    /// Add every area that sits completely inside the picked ones.
    pub(super) fn select_holes(&mut self) {
        let Some(ed) = &self.editor else { return };
        let holes = ed.holes_inside(&self.selection);
        if holes.is_empty() {
            self.note("Nothing sits completely inside this.");
            return;
        }
        self.note(format!("Added {} area{} from the inside.", holes.len(), plural(holes.len())));
        self.selection.extend(holes);
        self.selection.sort_unstable();
        self.selection.dedup();
    }

    // -------------------------------------------------------------- actions ----

    /// The colour that everything picked turns into: the one the user chose, or
    /// the one that makes sense. That is the largest of several colours, the
    /// most similar one for a single colour, and what lies around areas of one
    /// colour.
    pub(super) fn merge_target(&mut self) -> Option<i32> {
        let list = self.swatches().list.clone();
        if let Some(into) = self.into.filter(|l| list.iter().any(|s| s.0 == *l)) {
            return Some(into);
        }
        if let [one] = self.colours[..] {
            let look = seen(self.colour_of(one));
            let far = |l: i32| far2(&look, &seen(self.colour_of(l)));
            return list.iter().map(|s| s.0).filter(|&l| l != one).min_by(|&a, &b| far(a).total_cmp(&far(b)));
        }
        if !self.colours.is_empty() {
            let picked = list.iter().filter(|s| self.colours.contains(&s.0));
            return picked.max_by_key(|s| (s.1, std::cmp::Reverse(s.0))).map(|s| s.0);
        }
        let ed = self.editor.as_ref()?;
        let mut own: Vec<(i32, usize)> = Vec::new();
        for c in self.selection.iter().filter_map(|&c| ed.component(c)) {
            match own.iter_mut().find(|o| o.0 == c.label) {
                Some(o) => o.1 += c.area,
                None => own.push((c.label, c.area)),
            }
        }
        if own.len() > 1 {
            return own.into_iter().max_by_key(|&(l, n)| (n, std::cmp::Reverse(l))).map(|o| o.0);
        }
        let mut around: std::collections::HashMap<i32, usize> = Default::default();
        for id in ed.grow(&self.selection) {
            if self.selection.binary_search(&id).is_err() {
                if let Some(c) = ed.component(id) {
                    *around.entry(c.label).or_insert(0) += c.area;
                }
            }
        }
        around.into_iter().max_by_key(|&(l, n)| (n, std::cmp::Reverse(l))).map(|a| a.0)
    }

    pub(super) fn merge(&mut self) {
        if self.nothing_picked() {
            self.fail("Pick colours first: click one, then Ctrl+click more.".to_string());
            return;
        }
        let Some(target) = self.merge_target() else {
            self.fail("There is no other colour to merge into.".to_string());
            return;
        };
        let name = self.colour_of(target).to_hex();
        let Some(ed) = &mut self.editor else { return };
        let before = ed.steps();
        let (done, what) = if self.colours.is_empty() {
            let n = self.selection.len();
            (ed.merge(&self.selection, target), format!("{n} area{}", plural(n)))
        } else {
            let pairs: Vec<(i32, i32)> =
                self.colours.iter().filter(|&&l| l != target).map(|&l| (l, target)).collect();
            let n = pairs.len() + self.colours.contains(&target) as usize;
            (ed.merge_labels(&pairs), format!("{n} colour{}", plural(n)))
        };
        let changed = ed.steps() != before;
        match done {
            Ok(()) if changed => {
                self.clear_picks();
                self.render();
                self.note(format!("Merged {what} into {name}. Ctrl+Z takes it back."));
            }
            Ok(()) => self.note("These have that colour already."),
            Err(e) => self.fail(e),
        }
    }

    pub(super) fn remove(&mut self) {
        let Some(ed) = &mut self.editor else { return };
        let (done, what) = if !self.colours.is_empty() {
            let n = self.colours.len();
            (ed.remove_labels(&self.colours), format!("{n} colour{}", plural(n)))
        } else if !self.selection.is_empty() {
            let n = self.selection.len();
            (ed.remove_components(&self.selection), format!("{n} area{}", plural(n)))
        } else {
            self.fail("Pick a colour or an area first.".to_string());
            return;
        };
        match done {
            Ok(0) => self.note("Nothing is left to remove."),
            Ok(_) => {
                self.clear_picks();
                self.render();
                self.note(format!("Removed {what}: transparent now. Ctrl+Z takes it back."));
            }
            Err(e) => self.fail(e),
        }
    }

    pub(super) fn remove_background(&mut self) {
        let Some(ed) = &mut self.editor else { return };
        let areas = ed.border_components();
        if areas.is_empty() {
            self.note("No area touches the edge of the picture.");
            return;
        }
        match ed.remove_components_named(&areas, "Remove background") {
            Ok(0) => self.note("Nothing is left to remove."),
            Ok(_) => {
                self.clear_picks();
                self.render();
                self.note("Removed the background. Ctrl+Z takes it back.");
            }
            Err(e) => self.fail(e),
        }
    }

    /// The colour slider. Fewer colours than now: the ones that look alike are
    /// merged and every edit stays. More: the picture is read again.
    pub(super) fn set_colours(&mut self, count: usize) {
        let used = self.used_colours();
        if count == used {
            return;
        }
        if self.edits_at_risk() > 0 && count < used {
            let Some(ed) = &mut self.editor else { return };
            let gone = ed.reduce_to(count);
            self.clear_picks();
            self.render();
            self.note(format!("Merged the {gone} most similar shade{}.", plural(gone)));
            return;
        }
        if self.source.is_none() {
            self.fail("The picture of this project is gone, so there are no more colours.".to_string());
            return;
        }
        if self.confirm_rebuild(&format!("Going up to {count} colours")) {
            self.cfg.colors = count.clamp(2, 254);
            self.rebuild(format!("The picture has up to {count} colours now."));
        }
    }

    // -------------------------------------------------------------- recolour ----

    pub(super) fn start_recolour(&mut self, label: i32) {
        self.finish_recolour(true);
        let c = self.colour_of(label);
        self.recolour =
            Some(Recolour { label, before: c, now: paint_of(c).into(), hex: c.to_hex(), stepped: false });
    }

    /// Close the window, with the new colour or the old one.
    fn finish_recolour(&mut self, keep: bool) {
        let Some(r) = self.recolour.take() else { return };
        if !keep && r.stepped {
            if let Some(ed) = &mut self.editor {
                ed.undo();
            }
            self.render();
        } else if r.stepped {
            self.note(format!("Changed {} to {}.", r.before.to_hex(), self.colour_of(r.label).to_hex()));
        }
    }

    pub(super) fn recolour_window(&mut self, ctx: &egui::Context) {
        let Some(mut r) = self.recolour.take() else { return };
        let (mut open, mut keep, mut cancel) = (true, false, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        let before = r.now;
        egui::Window::new("Change colour")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-self.panel_width - 20.0, 64.0))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 8.0);
                colour_field(ui, &mut r.now);
                if r.now != before {
                    r.hex = solid(r.now).to_hex();
                }
                ui.horizontal(|ui| {
                    // Before and after, side by side.
                    let (pair, _) = ui.allocate_exact_size(egui::vec2(52.0, ROW), egui::Sense::hover());
                    ui.painter().rect_filled(pair, RADIUS, paint_of(r.before));
                    let half = egui::Rect::from_min_max(egui::pos2(pair.center().x, pair.top()), pair.max);
                    let round = egui::Rounding { ne: RADIUS, se: RADIUS, nw: 0.0, sw: 0.0 };
                    ui.painter().rect_filled(half, round, paint_of(solid(r.now)));
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut r.hex).desired_width(66.0).font(egui::TextStyle::Monospace),
                    );
                    if edit.changed() {
                        if let Some(c) = parse_color(&r.hex) {
                            r.now = egui::Color32::from_rgb(c.r, c.g, c.b).into();
                        }
                    }
                    keep = (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        || strong_button(ui, "Done", 0.0).clicked();
                    cancel |= quiet_button(ui, "Cancel", 0.0).clicked();
                });
            });
        if r.now != before {
            if let Some(ed) = &mut self.editor {
                ed.recolour(r.label, solid(r.now), !r.stepped);
                r.stepped = true;
            }
            self.render();
        }
        self.recolour = Some(r);
        if keep || !open || cancel {
            self.finish_recolour(!cancel);
        }
    }

    // -------------------------------------------------------------- controls ----

    /// What is picked, in words: "3 colours", "1 area".
    fn picked_text(&self) -> String {
        let (n, what) = match self.colours.len() {
            0 => (self.selection.len(), "area"),
            n => (n, "colour"),
        };
        format!("{n} {what}{}", plural(n))
    }

    fn picked_share(&mut self) -> f64 {
        let picked: usize = if self.colours.is_empty() {
            let ed = self.editor.as_ref();
            self.selection.iter().filter_map(|&c| ed?.component(c)).map(|c| c.area).sum()
        } else {
            let colours = self.colours.clone();
            self.swatches().list.iter().filter(|s| colours.contains(&s.0)).map(|s| s.1).sum()
        };
        picked as f64 / self.swatches().total.max(1) as f64
    }

    /// The colour the merge leads to, as a button that offers all the others.
    fn target_button(&mut self, ui: &mut egui::Ui, name: bool) {
        let Some(target) = self.merge_target() else { return };
        let colour = self.colour_of(target);
        let text = egui::RichText::new(if name { colour.to_hex() } else { "     ".into() }).size(12.0);
        let mut chosen = None;
        let (picked, all) = (self.colours.clone(), self.swatches().list.clone());
        let button = ui.menu_button(
            if name { text.color(ink_on(colour)).background_color(paint_of(colour)) } else { text },
            |ui| {
                ui.set_max_width(236.0);
                ui.label(egui::RichText::new("Merge into").size(11.5).color(DIM));
                for own in [true, false] {
                    let part: Vec<i32> =
                        all.iter().map(|s| s.0).filter(|l| picked.contains(l) == own).collect();
                    if part.is_empty() {
                        continue;
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                        for l in part {
                            let c = self.colour_of(l);
                            let (rect, r) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
                            swatch(ui, rect, c, r.hovered() || l == target);
                            if r.on_hover_text(c.to_hex()).clicked() {
                                chosen = Some(l);
                                ui.close_menu();
                            }
                        }
                    });
                    if own {
                        ui.separator();
                    }
                }
            },
        );
        let r = button.response;
        swatch(ui, r.rect.shrink(if name { 0.0 } else { 3.0 }), colour, r.hovered());
        if name {
            ui.painter().text(
                r.rect.center(),
                egui::Align2::CENTER_CENTER,
                colour.to_hex(),
                egui::FontId::proportional(12.0),
                ink_on(colour),
            );
        }
        r.on_hover_text("The colour that stays. Click to choose another one.");
        if chosen.is_some() {
            self.into = chosen;
        }
    }

    fn can_merge(&mut self) -> bool {
        let target = self.merge_target();
        target.is_some() && self.colours[..] != [target.unwrap_or(-1)]
    }

    /// The card under the palette: what can be done with what is picked.
    fn action_card(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none().fill(CARD).rounding(RADIUS + 3.0).inner_margin(egui::Margin::same(10.0)).show(
            ui,
            |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 7.0);
                let wide = ui.available_width();
                if self.nothing_picked() {
                    ui.label(egui::RichText::new("Click a colour, here or in the picture.").size(12.5).color(TEXT));
                    ui.label(
                        egui::RichText::new("Ctrl+click picks several. Then merge or remove them here.")
                            .size(11.5)
                            .color(DIM),
                    );
                    if quiet_button(ui, "Remove background", wide)
                        .on_hover_text("Everything that touches the edge of the picture (G)")
                        .clicked()
                    {
                        self.remove_background();
                    }
                    return;
                }
                let share = self.picked_share() * 100.0;
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("{} picked", self.picked_text())).size(13.0).color(TEXT));
                    let share = if share < 0.1 { "under 0.1 %".to_string() } else { format!("{share:.1} %") };
                    ui.label(egui::RichText::new(share).size(11.5).color(DIM));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if link(ui, "Clear").on_hover_text("Esc").clicked() {
                            self.clear_picks();
                        }
                    });
                });
                if self.nothing_picked() {
                    return;
                }
                let colours = !self.colours.is_empty();
                let many = self.colours.len().max(self.selection.len()) > 1;
                let noun = match (colours, many) {
                    (true, true) => "colours",
                    (true, false) => "colour",
                    (false, true) => "areas",
                    (false, false) => "area",
                };
                let half = (wide - 6.0) / 2.0;
                let can = self.can_merge();
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(can, |ui| {
                        if strong_button(ui, &format!("Merge {noun}"), half).on_hover_text("M").clicked() {
                            self.merge();
                        }
                    });
                    if danger_button(ui, &format!("Remove {noun}"), half)
                        .on_hover_text("Make it transparent (Delete)")
                        .clicked()
                    {
                        self.remove();
                    }
                });
                if self.nothing_picked() {
                    return;
                }
                if can {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Merge into").size(12.0).color(DIM));
                        self.target_button(ui, true);
                    });
                }
                ui.horizontal(|ui| {
                    let third = (wide - 12.0) / 3.0;
                    if colours {
                        let one = if let [l] = self.colours[..] { Some(l) } else { None };
                        ui.add_enabled_ui(one.is_some(), |ui| {
                            if quiet_button(ui, "Change\u{2026}", third)
                                .on_hover_text("Give this colour another value (R, or double click)")
                                .clicked()
                            {
                                self.start_recolour(one.unwrap_or(0));
                            }
                        });
                        if quiet_button(ui, "+ Similar", third)
                            .on_hover_text("Add the colour that looks most like these (S)")
                            .clicked()
                        {
                            self.pick_similar();
                        }
                        if quiet_button(ui, "Invert", third).on_hover_text("Pick all the others instead (I)").clicked() {
                            self.invert();
                        }
                    } else {
                        if quiet_button(ui, "Grow", third)
                            .on_hover_text("Add everything that touches it (Shift+scroll)")
                            .clicked()
                        {
                            self.grow(true);
                        }
                        if quiet_button(ui, "+ Inside", third)
                            .on_hover_text("Add the areas that lie completely inside (H)")
                            .clicked()
                        {
                            self.select_holes();
                        }
                        if quiet_button(ui, "Colour", third)
                            .on_hover_text("Pick this colour everywhere in the picture")
                            .clicked()
                        {
                            self.pick_their_colours();
                        }
                    }
                });
            },
        );
    }

    /// The same actions on the picture, next to where the eye is.
    pub(super) fn action_bar(&mut self, ctx: &egui::Context, stage: egui::Rect) {
        if self.nothing_picked() || self.loading.is_some() {
            return;
        }
        let at = egui::pos2(stage.center().x, stage.bottom() - 18.0);
        egui::Area::new(egui::Id::new("action-bar"))
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(at)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(PANEL)
                    .stroke(egui::Stroke::new(1.0f32, LINE))
                    .rounding(14.0)
                    .shadow(egui::epaint::Shadow {
                        offset: egui::vec2(0.0, 6.0),
                        blur: 18.0,
                        spread: 0.0,
                        color: egui::Color32::from_black_alpha(110),
                    })
                    .inner_margin(egui::Margin::symmetric(10.0, 7.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for &l in self.colours.iter().take(8) {
                                let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                                swatch(ui, rect, self.colour_of(l), false);
                            }
                            ui.label(egui::RichText::new(self.picked_text()).size(12.5).color(TEXT));
                            ui.add_space(4.0);
                            if self.can_merge() {
                                if strong_button(ui, "Merge into", 0.0).on_hover_text("M").clicked() {
                                    self.merge();
                                }
                                if !self.nothing_picked() {
                                    self.target_button(ui, false);
                                }
                            }
                            if danger_button(ui, "Remove", 0.0).on_hover_text("Delete").clicked() {
                                self.remove();
                            }
                            if link(ui, "Esc").on_hover_text("Let go of it").clicked() {
                                self.clear_picks();
                            }
                        });
                    });
            });
    }

    /// Right click on a colour, or on the picture.
    pub(super) fn pick_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(210.0);
        let what = self.picked_text();
        ui.label(egui::RichText::new(what).size(11.5).color(DIM));
        let can = self.can_merge();
        let target = self.merge_target().map(|t| self.colour_of(t).to_hex()).unwrap_or_default();
        if menu_item(ui, &format!("Merge into {target}"), "M", "", can) {
            self.merge();
            ui.close_menu();
        }
        if menu_item(ui, "Remove", "Del", "", true) {
            self.remove();
            ui.close_menu();
        }
        ui.separator();
        if let [one] = self.colours[..] {
            if menu_item(ui, "Change colour\u{2026}", "R", "", true) {
                self.start_recolour(one);
                ui.close_menu();
            }
            if menu_item(ui, "Copy colour code", "", "", true) {
                let hex = self.colour_of(one).to_hex();
                self.note(format!("Copied {hex}."));
                ui.output_mut(|o| o.copied_text = hex);
                ui.close_menu();
            }
        }
        if self.colours.is_empty() {
            if menu_item(ui, "Pick the whole colour", "", "", true) {
                self.pick_their_colours();
                ui.close_menu();
            }
        } else if menu_item(ui, "Add a similar colour", "S", "", true) {
            self.pick_similar();
            ui.close_menu();
        }
    }

    // --------------------------------------------------------------- palette ----

    pub(super) fn palette_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "Colours", true, |ui| {
            self.palette_grid(ui);
            ui.add_space(2.0);
            self.action_card(ui);
            ui.add_space(6.0);

            let used = self.used_colours();
            let mut count = self.color_drag.unwrap_or(used as f32);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Number of colours").size(12.5).color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(format!("{count:.0}")).size(12.5).color(TEXT));
                });
            });
            let slider = egui::Slider::new(&mut count, 2.0..=128.0).logarithmic(true).step_by(1.0);
            let r = ui
                .add_enabled_ui(self.cfg.palette.is_empty(), |ui| wide_slider(ui, slider))
                .inner
                .on_hover_text("To the left, the shades that look most alike become one.");
            if r.dragged() {
                self.color_drag = Some(count);
            } else if r.drag_stopped() || r.changed() {
                self.color_drag = None;
                self.set_colours(count.round() as usize);
            }

            ui.horizontal(|ui| {
                let order = if self.sort_by_size { "Sort by look" } else { "Sort by size" };
                if link(ui, order).clicked() {
                    self.sort_by_size = !self.sort_by_size;
                }
                if link(ui, "All").on_hover_text("Ctrl+A").clicked() {
                    self.pick_all();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.cfg.palette.is_empty() {
                        let hint = "Use only the colours in a file: one per line or comma separated (#rgb, #rrggbb)";
                        if link(ui, "Own palette\u{2026}").on_hover_text(hint).clicked() {
                            self.load_palette();
                        }
                    } else if link(ui, "Free the palette").on_hover_text("Take the colours from the picture again").clicked()
                    {
                        self.clear_palette();
                    }
                });
            });
            if !self.cfg.palette.is_empty() {
                let from = self.palette_path.as_ref().and_then(|p| p.file_name());
                let from = from.map_or(String::new(), |n| format!(" from {}", n.to_string_lossy()));
                let text = format!("Only the {} colours{from} can appear.", self.cfg.palette.len());
                ui.label(egui::RichText::new(text).size(11.0).color(DIM));
            }
        });
    }

    fn palette_grid(&mut self, ui: &mut egui::Ui) {
        let list = self.swatches().list.clone();
        let total = self.swatches().total.max(1);
        let gap = 6.0;
        let wide = ui.available_width();
        // A handful of colours has room for names, many become a field.
        let named = list.len() <= 10;
        let side = 30.0;
        let columns = if named { 2 } else { ((wide + gap) / (side + gap)).floor().max(1.0) as usize };
        let cell = egui::vec2((wide - gap * (columns - 1) as f32) / columns as f32, if named { 34.0 } else { side });
        let rows = list.len().div_ceil(columns);
        let size = egui::vec2(wide, (rows as f32 * (cell.y + gap) - gap).max(0.0));
        let (field, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let (command, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        self.hover_swatch = None;
        let mut under = None;
        let mut released = false;
        for (i, &(label, area)) in list.iter().enumerate() {
            let at = egui::vec2((i % columns) as f32 * (cell.x + gap), (i / columns) as f32 * (cell.y + gap));
            let rect = egui::Rect::from_min_size(field.min + at, cell);
            let response = ui.interact(rect, ui.id().with(("swatch", label)), egui::Sense::click_and_drag());
            let colour = self.colour_of(label);
            let picked = self.colours.contains(&label);
            let hot = response.hovered() || self.hover_pixel == Some(label);
            if response.hovered() {
                self.hover_swatch = Some(label);
            }
            if pointer.map_or(false, |p| rect.contains(p)) {
                under = Some(label);
            }
            let share = area as f64 * 100.0 / total as f64;
            let share = if share < 0.1 { "< 0.1 %".to_string() } else { format!("{share:.1} %") };
            if ui.is_rect_visible(rect) {
                let chip = if named {
                    let fill = if picked { ACCENT_DIM } else if hot { CARD_HOVER } else { CARD };
                    ui.painter().rect_filled(rect, RADIUS, fill);
                    if picked {
                        ui.painter().rect_stroke(rect, RADIUS, egui::Stroke::new(1.5f32, ACCENT));
                    }
                    let chip = egui::Rect::from_min_size(rect.min + egui::vec2(5.0, 5.0), egui::vec2(24.0, 24.0));
                    let text = chip.right() + 8.0;
                    let write = |y: f32, text_: &str, size: f32, c: egui::Color32| {
                        ui.painter().text(
                            egui::pos2(text, rect.center().y + y),
                            egui::Align2::LEFT_CENTER,
                            text_,
                            egui::FontId::proportional(size),
                            c,
                        );
                    };
                    write(-6.5, &colour.to_hex(), 12.0, TEXT);
                    write(7.0, &share, 10.5, if picked { TEXT } else { DIM });
                    chip
                } else {
                    rect
                };
                swatch(ui, chip, colour, hot && !named);
                if picked {
                    if !named {
                        ui.painter().rect_stroke(rect.expand(2.0), RADIUS, egui::Stroke::new(2.0f32, ACCENT));
                    }
                    tick(ui.painter(), chip.center(), ink_on(colour));
                }
            }
            let twice = self.last_click;
            if response.clicked() {
                self.last_click = Some(label);
                self.pick_colour(label, command, shift);
            }
            if response.double_clicked() && !command && twice == Some(label) {
                self.colours = vec![label];
                self.start_recolour(label);
            }
            if response.secondary_clicked() && !picked {
                self.colours.clear();
                self.pick_colour(label, false, false);
            }
            if response.drag_started_by(egui::PointerButton::Primary) {
                self.drag_colour = Some(label);
            }
            released |= response.drag_stopped();
            response
                .on_hover_text(format!("{} \u{00b7} {share}\nDrop a colour here to merge it.", colour.to_hex()))
                .context_menu(|ui| self.pick_menu(ui));
        }
        // A colour dropped on another one becomes that one.
        if let (Some(from), Some(p)) = (self.drag_colour, pointer) {
            let painter =
                ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("dragged-colour")));
            let rect = egui::Rect::from_center_size(p + egui::vec2(10.0, 10.0), egui::vec2(26.0, 26.0));
            painter.rect_filled(rect, 6.0, paint_of(self.colour_of(from)));
            painter.rect_stroke(rect, 6.0, egui::Stroke::new(2.0f32, egui::Color32::WHITE));
        }
        if released {
            if let (Some(from), Some(to)) = (self.drag_colour, under) {
                if from != to {
                    if !self.colours.contains(&from) {
                        self.colours = vec![from];
                    }
                    self.selection.clear();
                    self.into = Some(to);
                    self.merge();
                }
            }
            self.drag_colour = None;
        }
    }
}

fn solid(c: egui::ecolor::Hsva) -> Rgba {
    let [r, g, b] = c.to_srgb();
    Rgba::new(r, g, b, 255)
}

/// How pale and how dark in a field, and the hue in a bar under it.
fn colour_field(ui: &mut egui::Ui, now: &mut egui::ecolor::Hsva) {
    use egui::ecolor::Hsva;
    const STEPS: u32 = 24;
    let wide = 264.0;
    let grid = |ui: &egui::Ui, rect: egui::Rect, rows: u32, colour: &dyn Fn(f32, f32) -> Hsva| {
        let mut mesh = egui::Mesh::default();
        for y in 0..=rows {
            for x in 0..=STEPS {
                let (u, v) = (x as f32 / STEPS as f32, y as f32 / rows as f32);
                mesh.colored_vertex(rect.lerp_inside(egui::vec2(u, v)), colour(u, v).into());
                if x < STEPS && y < rows {
                    let i = y * (STEPS + 1) + x;
                    mesh.add_triangle(i, i + 1, i + STEPS + 1);
                    mesh.add_triangle(i + 1, i + STEPS + 1, i + STEPS + 2);
                }
            }
        }
        ui.painter().add(mesh);
    };
    // The rings reach out of the field; the room around it keeps them whole.
    const ROOM: f32 = 9.0;
    let place = |r: &egui::Response, rect: egui::Rect| {
        let p = r.interact_pointer_pos()?;
        let at = (p - rect.min) / rect.size();
        Some((at.x.clamp(0.0, 1.0), at.y.clamp(0.0, 1.0)))
    };
    let ring = |ui: &egui::Ui, at: egui::Pos2, fill: Hsva| {
        ui.painter().circle(at, 7.0, fill, egui::Stroke::new(2.0f32, egui::Color32::WHITE));
        ui.painter().circle_stroke(at, 8.5, egui::Stroke::new(1.0f32, egui::Color32::from_black_alpha(140)));
    };
    let (outer, r) = ui.allocate_exact_size(egui::vec2(wide, 150.0) + egui::Vec2::splat(2.0 * ROOM), egui::Sense::click_and_drag());
    let rect = outer.shrink(ROOM);
    if let Some((s, v)) = place(&r, rect) {
        (now.s, now.v) = (s, 1.0 - v);
    }
    let hue = now.h;
    grid(ui, rect, STEPS, &|u, v| Hsva::new(hue, u, 1.0 - v, 1.0));
    ring(ui, rect.lerp_inside(egui::vec2(now.s, 1.0 - now.v)), Hsva { a: 1.0, ..*now });
    let (outer, r) = ui.allocate_exact_size(egui::vec2(wide + 2.0 * ROOM, 16.0 + ROOM), egui::Sense::click_and_drag());
    let rect = egui::Rect::from_min_size(outer.min + egui::vec2(ROOM, 0.0), egui::vec2(wide, 16.0));
    if let Some((h, _)) = place(&r, rect) {
        now.h = h.min(0.999);
    }
    grid(ui, rect, 1, &|u, _| Hsva::new(u, 1.0, 1.0, 1.0));
    ring(ui, rect.lerp_inside(egui::vec2(now.h, 0.5)), Hsva::new(now.h, 1.0, 1.0, 1.0));
}

pub(super) fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}
