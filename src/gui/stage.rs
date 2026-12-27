//! The stage: the original, the result, and the pointer on them.
//!
//! Neither picture is one big texture that the graphics card shrinks or blows
//! up. What is on screen is drawn for exactly the pixels it covers, at every
//! zoom: the original as the average of the pixels under each point, the result
//! from its curves. That runs on a thread of its own. A small copy of the whole
//! picture stands in while the sharp one is on its way.

use super::*;
use crate::art::Frame;
use crate::preview::View;
use std::sync::mpsc::{channel, Receiver};

/// The longer side of the copy that stands in.
const BASE: usize = 1600;
const MAX_ZOOM: f32 = 64.0;

/// Which of the two pictures.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Original = 0,
    Result = 1,
}

/// One of the pictures, ready to paint.
#[derive(Default)]
pub(super) struct Lens {
    /// Moves when the content changes.
    pub content: u64,
    base: Option<(u64, egui::TextureHandle)>,
    sharp: Option<Sharp>,
    job: Option<Receiver<(u64, View, egui::ColorImage)>>,
}

struct Sharp {
    content: u64,
    view: View,
    tex: egui::TextureHandle,
}

impl Lens {
    pub fn changed(&mut self) {
        self.content += 1;
    }

    /// Is a sharp picture on its way?
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Receive a finished preview even if its pane is no longer visible.
    /// Switching the view must not leave the completed receiver marked busy.
    pub fn collect(&mut self, ctx: &egui::Context, name: &str) {
        if let Some(job) = &self.job {
            match job.try_recv() {
                Ok((content, view, image)) => {
                    let options = egui::TextureOptions::LINEAR;
                    let tex = match self.sharp.take() {
                        Some(mut s) => {
                            s.tex.set(image, options);
                            s.tex
                        }
                        None => ctx.load_texture(name, image, options),
                    };
                    self.sharp = Some(Sharp { content, view, tex });
                    self.job = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.job = None,
                Err(_) => {}
            }
        }
    }

    /// Is the sharp picture the one to show now?
    #[cfg(test)]
    pub fn settled(&self) -> bool {
        self.job.is_none() && self.sharp.as_ref().map_or(false, |s| s.content == self.content)
    }

    #[cfg(test)]
    pub fn scale(&self) -> Option<f64> {
        self.sharp.as_ref().map(|s| s.view.scale)
    }
}

/// The veil over everything that is not picked.
pub(super) struct Veil {
    key: (u64, View, u64),
    tex: egui::TextureHandle,
}

fn colour_image(size: [usize; 2], rgba: &[u8]) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied(size, rgba)
}

impl EditorApp {
    /// How to draw one side, as a job for another thread.
    fn painter_of(&self, side: Side) -> Option<Box<dyn Fn(&View) -> Vec<u8> + Send>> {
        match (side, &self.original) {
            (Side::Original, Some(img)) => {
                let (img, detail) = (img.clone(), self.detail() as f64);
                Some(Box::new(move |v| {
                    let v = View { scale: v.scale * detail, x: v.x / detail, y: v.y / detail, ..*v };
                    crate::preview::sample(&img, &v)
                }))
            }
            _ => {
                let art = self.art.clone();
                Some(Box::new(move |v| crate::preview::draw_art(&art, v)))
            }
        }
    }

    /// The part of the plane one side fills. A sticker is larger than its
    /// picture.
    fn page_of(&self, side: Side) -> Frame {
        match (side, &self.editor) {
            (Side::Result, _) if self.art.frame.width > 0 => self.art.frame,
            (_, Some(e)) => Frame { x: 0, y: 0, width: e.width, height: e.height },
            _ => Frame { x: 0, y: 0, width: 1, height: 1 },
        }
    }

    /// Order only what the current view needs.
    fn refresh_lens(&mut self, ctx: &egui::Context, side: Side, view: View) {
        let page = self.page_of(side);
        let Some(paint) = self.painter_of(side) else { return };
        let lens = &mut self.lenses[side as usize];
        let name = if side == Side::Original { "original" } else { "result" };
        if lens.base.as_ref().map_or(true, |b| b.0 != lens.content) {
            let scale = (BASE as f64 / page.width.max(page.height) as f64).min(1.0);
            let size = |n: usize| ((n as f64 * scale).ceil() as usize).max(1);
            let (x, y) = (page.x as f64, page.y as f64);
            let whole = View { width: size(page.width), height: size(page.height), scale, x, y };
            let image = colour_image([whole.width, whole.height], &paint(&whole));
            lens.base = Some((lens.content, ctx.load_texture(name, image, egui::TextureOptions::LINEAR)));
        }
        let fresh = lens.sharp.as_ref().map_or(false, |s| s.content == lens.content && s.view == view);
        if !fresh && lens.job.is_none() && view.width > 0 && view.height > 0 {
            let (tx, rx) = channel();
            let (content, ctx) = (lens.content, ctx.clone());
            std::thread::spawn(move || {
                let image = colour_image([view.width, view.height], &paint(&view));
                if tx.send((content, view, image)).is_ok() {
                    ctx.request_repaint();
                }
            });
            lens.job = Some(rx);
        }
    }

    /// Where the page of a side lies on the screen when the picture lies at
    /// `image`.
    fn page_rect(&self, side: Side, image: egui::Rect) -> egui::Rect {
        let f = self.page_of(side);
        egui::Rect::from_min_size(
            image.min + egui::vec2(f.x as f32, f.y as f32) * self.zoom,
            egui::vec2(f.width as f32, f.height as f32) * self.zoom,
        )
    }

    /// The part of a page that a pane shows, in real pixels of the screen.
    fn view_of(&self, side: Side, pane: egui::Rect, image: egui::Rect, ppp: f32) -> View {
        let seen = self.page_rect(side, image).intersect(pane);
        let empty = View { width: 0, height: 0, scale: 1.0, x: 0.0, y: 0.0 };
        if !seen.is_positive() {
            return empty;
        }
        let (x0, y0) = ((seen.min.x * ppp).floor(), (seen.min.y * ppp).floor());
        let (x1, y1) = ((seen.max.x * ppp).ceil(), (seen.max.y * ppp).ceil());
        View {
            width: ((x1 - x0) as usize).min(8192),
            height: ((y1 - y0) as usize).min(8192),
            scale: (self.zoom * ppp) as f64,
            x: ((x0 / ppp - image.min.x) / self.zoom) as f64,
            y: ((y0 / ppp - image.min.y) / self.zoom) as f64,
        }
    }

    /// Darken what is not picked and draw a line around what is.
    fn refresh_veil(&mut self, ctx: &egui::Context, view: View) {
        use std::hash::{Hash, Hasher};
        let Some(ed) = &self.editor else { return };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let hover = self.hover_swatch.filter(|_| self.drag_colour.is_none());
        (&self.colours, &self.selection, hover).hash(&mut h);
        let key = (ed.version(), view, h.finish());
        if self.nothing_picked() && hover.is_none() || view.width == 0 || view.height == 0 {
            self.veil = None;
            return;
        }
        if self.veil.as_ref().map_or(false, |v| v.key == key) {
            return;
        }
        let mut colours = vec![false; ed.palette.len()];
        let mut areas = vec![false; ed.components().len()];
        match hover {
            Some(l) => colours[l as usize] = true,
            None => {
                self.colours.iter().for_each(|&l| colours[l as usize] = true);
                self.selection.iter().for_each(|&c| areas[c as usize] = true);
            }
        }
        let by_area = hover.is_none() && self.colours.is_empty();
        let on = |x: usize, y: usize| {
            if by_area {
                ed.component_at(x, y).map_or(false, |c| areas[c as usize])
            } else {
                let l = ed.labels[y * ed.width + x];
                l >= 0 && colours[l as usize]
            }
        };
        // The page can be larger than the picture: there is nothing to pick.
        let spot = |i: usize, from: f64, n: usize| {
            let at = from + (i as f64 + 0.5) / view.scale;
            (at >= 0.0 && at < n as f64).then_some(at as usize)
        };
        let xs: Vec<Option<usize>> = (0..view.width).map(|x| spot(x, view.x, ed.width)).collect();
        let mask: Vec<bool> = (0..view.height)
            .flat_map(|y| {
                let sy = spot(y, view.y, ed.height);
                let (xs, on) = (&xs, &on);
                xs.iter().map(move |&sx| sx.zip(sy).map_or(false, |(x, y)| on(x, y)))
            })
            .collect();
        let dark = egui::Color32::from_rgba_premultiplied(8, 9, 11, if hover.is_some() { 140 } else { 165 });
        let line = egui::Color32::from_rgb(120, 190, 255);
        let (w, h) = (view.width, view.height);
        let reach = ((ctx.pixels_per_point() * 1.4).round() as usize).max(1);
        let mut pixels = vec![egui::Color32::TRANSPARENT; w * h];
        for (i, p) in pixels.iter_mut().enumerate() {
            if mask[i] {
                continue;
            }
            let (x, y) = (i % w, i / w);
            let near = (x >= reach && mask[i - reach])
                || (x + reach < w && mask[i + reach])
                || (y >= reach && mask[i - reach * w])
                || (y + reach < h && mask[i + reach * w]);
            *p = if near { line } else { dark };
        }
        let image = egui::ColorImage { size: [w, h], pixels };
        let tex = match self.veil.take() {
            Some(mut v) => {
                v.tex.set(image, egui::TextureOptions::NEAREST);
                v.tex
            }
            None => ctx.load_texture("veil", image, egui::TextureOptions::NEAREST),
        };
        self.veil = Some(Veil { key, tex });
    }

    /// The squares behind a transparent picture: dark ones, or light ones when
    /// the picture itself is dark.
    fn board(&mut self, ctx: &egui::Context) -> egui::TextureId {
        let mut sum = (0.0, 0usize);
        for (l, area) in self.swatches().list.clone() {
            sum = (sum.0 + self.colour_of(l).luma() * area as f64, sum.1 + area);
        }
        let mut light = sum.1 > 0 && sum.0 / (sum.1 as f64) < 95.0;
        if self.cfg.art.make == crate::art::Make::Sticker {
            // There its border is what has to stand out.
            light = self.cfg.art.border_color.luma() < 95.0;
        }
        if self.board.as_ref().map_or(true, |b| b.0 != light) {
            let (a, b) = if light { (228, 206) } else { (38, 47) };
            let pixels = [a, b, b, a].map(egui::Color32::from_gray).to_vec();
            let image = egui::ColorImage { size: [2, 2], pixels };
            let options = egui::TextureOptions {
                wrap_mode: egui::TextureWrapMode::Repeat,
                ..egui::TextureOptions::NEAREST
            };
            self.board = Some((light, ctx.load_texture("board", image, options)));
        }
        self.board.as_ref().map_or(egui::TextureId::default(), |b| b.1.id())
    }

    /// Zoom by a factor around a point of the pane.
    fn zoom_at(&mut self, factor: f32, point: egui::Vec2) {
        let zoom = (self.zoom * factor).clamp(0.02, MAX_ZOOM);
        self.pan = point - (point - self.pan) * (zoom / self.zoom);
        self.zoom = zoom;
    }

    /// Zoom around the middle of the stage. The wheel zooms around the pointer;
    /// a button or a key has no place of its own.
    pub(super) fn zoom_to(&mut self, zoom: f32) {
        self.zoom_at(zoom / self.zoom, self.stage / 2.0);
    }

    /// How many traced pixels one pixel of the picture has: 2 at detail 2x.
    pub(super) fn detail(&self) -> f32 {
        match (&self.editor, &self.original) {
            (Some(ed), Some(img)) if img.width > 0 => ed.width as f32 / img.width as f32,
            _ => 1.0,
        }
    }

    /// The zoom as the user reads it, in pixels of the picture.
    pub(super) fn percent(&self) -> f32 {
        self.zoom * self.detail() * 100.0
    }

    /// One pixel of the picture is one pixel of the screen.
    pub(super) fn actual_size(&mut self) {
        self.zoom_to(1.0 / self.detail());
    }

    pub(super) fn canvas(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().frame(egui::Frame::none().fill(BG)).show(ctx, |ui| {
            let full = ui.max_rect();
            match self.editor.as_ref().map(|e| (e.width as f32, e.height as f32)) {
                Some(size) => self.picture_stage(ui, full, size),
                None => self.start_stage(ui, full),
            }
        });
    }

    fn picture_stage(&mut self, ui: &mut egui::Ui, full: egui::Rect, (w, h): (f32, f32)) {
        let ctx = ui.ctx().clone();
        // Two ways to compare, with one zoom and one pan, so both always show
        // the same place: a seam over one picture, or two panes.
        let peek = ui.input(|i| i.key_down(egui::Key::O) && !i.modifiers.any()) && !ctx.wants_keyboard_input();
        let view = if peek { ViewMode::Original } else { self.view };
        let side = view == ViewMode::Side && full.width() >= 420.0;
        let split = view == ViewMode::Split;
        let gap = if side { 2.0 } else { 0.0 };
        let pane = egui::vec2(if side { (full.width() - gap) / 2.0 } else { full.width() }, full.height());
        let left = egui::Rect::from_min_size(full.min, pane);
        let right = if side { left.translate(egui::vec2(pane.x + gap, 0.0)) } else { left };

        self.stage = pane;
        if self.fit_pending && pane.x > 40.0 && pane.y > 40.0 {
            let page = self.page_of(Side::Result);
            let whole = egui::vec2(page.width as f32, page.height as f32);
            self.zoom = ((pane.x - 48.0) / whole.x).min((pane.y - 48.0) / whole.y).clamp(0.02, MAX_ZOOM);
            self.pan = (pane - whole * self.zoom) / 2.0 - egui::vec2(page.x as f32, page.y as f32) * self.zoom;
            self.fit_pending = false;
        }
        // A spot from the report lands in the middle, at a zoom where an edge
        // fills the eye.
        if let Some(spot) = self.spot.filter(|_| self.spot_pending) {
            self.zoom = self.zoom.max(4.0);
            self.pan = pan_to_centre(pane, spot, self.zoom);
        }
        self.spot_pending = false;

        let response = ui.interact(full, ui.id().with("stage"), egui::Sense::click_and_drag());
        let used = self.seam(ui, full, split);
        self.pointer_on_stage(ui, &response, (left, right), (w, h), used);

        // Never out of reach: at least a corner of the picture stays in view.
        let size = egui::vec2(w, h) * self.zoom;
        let keep = egui::vec2(60.0f32.min(size.x), 60.0f32.min(size.y));
        self.pan = self.pan.max(keep - size).min(pane - keep);

        let image = |pane: egui::Rect| egui::Rect::from_min_size(pane.min + self.pan, size);
        let (on_left, on_right) = (image(left), image(right));
        let window = self.view_of(Side::Result, right, on_right, ctx.pixels_per_point());
        if side || split || view == ViewMode::Original {
            let same = self.view_of(Side::Original, left, on_left, ctx.pixels_per_point());
            self.refresh_lens(&ctx, Side::Original, same);
        }
        if view != ViewMode::Original {
            self.refresh_lens(&ctx, Side::Result, window);
        }
        self.refresh_veil(&ctx, window);
        let board = self.board(&ctx);
        match view {
            ViewMode::Side if side => {
                self.paint_pane(ui, left, on_left, Side::Original, board);
                self.paint_pane(ui, right, on_right, Side::Result, board);
                caption(ui, left, "Original", false);
                caption(ui, right, "Result", false);
            }
            ViewMode::Split => {
                let seam = full.left() + full.width() * self.wipe;
                let (mut a, mut b) = (full, full);
                a.max.x = seam;
                b.min.x = seam;
                self.paint_pane(ui, a, on_left, Side::Original, board);
                self.paint_pane(ui, b, on_right, Side::Result, board);
                paint_seam(&ui.painter_at(full), full, seam);
                caption(ui, a, "Original", false);
                caption(ui, b, "Result", true);
            }
            ViewMode::Original => {
                self.paint_pane(ui, full, on_left, Side::Original, board);
                caption(ui, full, "Original", false);
            }
            _ => self.paint_pane(ui, full, on_right, Side::Result, board),
        }
        if let Some((x, y)) = self.spot {
            let cell = crate::quality::CELL as f32 * self.zoom;
            let spot = egui::Rect::from_min_size(
                on_right.min + egui::vec2(x, y) * self.zoom,
                egui::vec2(cell, cell),
            );
            ui.painter_at(right).rect_stroke(spot, 3.0, egui::Stroke::new(2.0f32, WARN));
        }
        if let (Some(from), Some(to)) = (self.marquee, ui.input(|i| i.pointer.interact_pos())) {
            let rect = egui::Rect::from_two_pos(from, to);
            ui.painter_at(full).rect(rect, 0.0, ACCENT.gamma_multiply(0.15), egui::Stroke::new(1.0f32, ACCENT));
        }
        self.action_bar(&ctx, full);
    }

    /// The seam between original and result: drag it. Returns whether the
    /// pointer belongs to it.
    fn seam(&mut self, ui: &mut egui::Ui, full: egui::Rect, split: bool) -> bool {
        if !split {
            return false;
        }
        let x = full.left() + full.width() * self.wipe;
        let grip = egui::Rect::from_x_y_ranges(x - 9.0..=x + 9.0, full.y_range());
        let r = ui.interact(grip, ui.id().with("compare-seam"), egui::Sense::click_and_drag());
        if r.hovered() || r.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if let Some(p) = r.interact_pointer_pos().filter(|_| r.dragged()) {
            self.wipe = ((p.x - full.left()) / full.width().max(1.0)).clamp(0.03, 0.97);
        }
        r.hovered() || r.dragged()
    }

    fn pointer_on_stage(
        &mut self,
        ui: &mut egui::Ui,
        response: &egui::Response,
        (left, right): (egui::Rect, egui::Rect),
        (w, h): (f32, f32),
        seam: bool,
    ) {
        let (shift, command, space) =
            ui.input(|i| (i.modifiers.shift, i.modifiers.command, i.key_down(egui::Key::Space)));
        let pane_of = |p: egui::Pos2| if right.contains(p) { right } else { left };
        let spot_of = |app: &EditorApp, p: egui::Pos2| (p - pane_of(p).min - app.pan) / app.zoom;
        let pixel_of = |app: &EditorApp, p: egui::Pos2| {
            let s = spot_of(app, p);
            (s.x >= 0.0 && s.y >= 0.0 && s.x < w && s.y < h).then_some((s.x as usize, s.y as usize))
        };
        self.hover_pixel = None;
        if let Some(p) = response.hover_pos().filter(|_| !seam) {
            if let (Some((x, y)), Some(ed)) = (pixel_of(self, p), &self.editor) {
                self.hover_pixel = Some(ed.labels[y * ed.width + x]).filter(|&l| l >= 0);
            }
            // The wheel zooms around the pointer. With Shift it grows the picked
            // areas; Windows turns that into sideways scrolling, so both axes
            // are read.
            let (wheel, pinch) = ui.input(|i| (i.raw_scroll_delta, i.zoom_delta()));
            let scroll = if wheel.y.abs() > wheel.x.abs() { wheel.y } else { wheel.x };
            if shift && scroll.abs() > 0.5 && !self.selection.is_empty() {
                self.grow(scroll > 0.0);
            } else {
                let factor = if pinch != 1.0 { pinch } else { 1.15f32.powf(wheel.y / 50.0) };
                if factor != 1.0 {
                    self.zoom_at(factor, p - pane_of(p).min);
                }
            }
            let held = ui.input(|i| i.pointer.any_down());
            ui.ctx().set_cursor_icon(match (space, held) {
                (true, true) => egui::CursorIcon::Grabbing,
                (true, false) => egui::CursorIcon::Grab,
                _ => egui::CursorIcon::Crosshair,
            });
        }
        if seam {
            return;
        }
        let at = response.interact_pointer_pos();
        if response.clicked() && !space {
            match at.and_then(|p| pixel_of(self, p)) {
                Some((x, y)) => self.pick_at(x, y, command || shift),
                None => self.clear_picks(),
            }
            // The second click has let go of the colour again by now.
            let twice = self.last_click == self.hover_pixel;
            self.last_click = self.hover_pixel;
            if let (true, Tool::Colour, Some(label)) =
                (response.double_clicked() && twice && !command, self.tool, self.hover_pixel)
            {
                self.colours = vec![label];
                self.start_recolour(label);
            }
        }
        // A right click picks what is under it, unless that is picked already,
        // and offers what can be done with it.
        if response.secondary_clicked() {
            if let Some((x, y)) = at.and_then(|p| pixel_of(self, p)) {
                let id = self.editor.as_ref().and_then(|e| e.component_at(x, y));
                let label = id.and_then(|i| self.editor.as_ref()?.component(i)).map(|c| c.label);
                let picked = label.map_or(false, |l| self.colours.contains(&l))
                    || id.map_or(false, |i| self.selection.binary_search(&i).is_ok());
                if !picked {
                    self.clear_picks();
                    self.pick_at(x, y, false);
                }
            }
        }
        if !self.nothing_picked() {
            response.clone().context_menu(|ui| self.pick_menu(ui));
        }

        // Dragging moves the picture. With the area tool the left button draws
        // a box around what to pick.
        let primary = response.dragged_by(egui::PointerButton::Primary);
        if self.tool == Tool::Area && !space {
            if response.drag_started_by(egui::PointerButton::Primary) {
                self.marquee = ui.input(|i| i.pointer.press_origin());
            }
            if response.drag_stopped() {
                if let (Some(from), Some(to)) = (self.marquee.take(), at) {
                    let (a, b) = (spot_of(self, from), spot_of(self, to));
                    self.pick_box((a.x, a.y), (b.x, b.y), command || shift);
                }
            }
        }
        if response.dragged() && !(primary && self.marquee.is_some()) {
            self.pan += response.drag_delta();
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
    }

    fn paint_pane(&self, ui: &egui::Ui, pane: egui::Rect, image: egui::Rect, side: Side, board: egui::TextureId) {
        let painter = ui.painter_at(pane);
        let whole = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let page = self.page_rect(side, image);
        let squares = egui::Rect::from_min_size(egui::Pos2::ZERO, page.size() / 20.0);
        painter.image(board, page, squares, egui::Color32::WHITE);
        let ppp = ui.ctx().pixels_per_point();
        let place = |v: &View| {
            let at = egui::vec2(v.x as f32, v.y as f32) * self.zoom;
            let size = egui::vec2(v.width as f32, v.height as f32) * (self.zoom / v.scale as f32);
            let mut min = image.min + at;
            if v.scale == (self.zoom * ppp) as f64 {
                min = egui::pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
            }
            egui::Rect::from_min_size(min, size)
        };
        let lens = &self.lenses[side as usize];
        let sharp = lens.sharp.as_ref().filter(|s| s.content == lens.content);
        let seen = page.intersect(pane);
        let covered = sharp.map_or(false, |s| place(&s.view).expand(1.0).contains_rect(seen));
        if !covered {
            if let Some((_, tex)) = &lens.base {
                painter.image(tex.id(), page, whole, egui::Color32::WHITE);
            }
        }
        if let Some(s) = sharp {
            painter.image(s.tex.id(), place(&s.view), whole, egui::Color32::WHITE);
        }
        if let Some(veil) = &self.veil {
            painter.image(veil.tex.id(), place(&veil.key.1), whole, egui::Color32::WHITE);
        }
    }

    /// Nothing is open yet: one card that says what to do. The whole stage is
    /// the button.
    fn start_stage(&mut self, ui: &mut egui::Ui, full: egui::Rect) {
        let response = ui.interact(full, ui.id().with("stage-open"), egui::Sense::click());
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        // A file that is gone is no help; one of two with the same name gets
        // its folder.
        let recent: Vec<PathBuf> = self.recent.iter().filter(|p| p.is_file()).take(5).cloned().collect();
        let more = if recent.is_empty() { 0.0 } else { 40.0 + 26.0 * recent.len() as f32 };
        let card = egui::Rect::from_center_size(full.center(), egui::vec2(480.0, 262.0 + more));
        let painter = ui.painter();
        painter.rect_filled(card, 18.0, PANEL);
        dashed_frame(painter, card.shrink(10.0), if response.hovered() { ACCENT } else { LINE });
        let mut ui = ui.child_ui(card.shrink(30.0), egui::Layout::top_down(egui::Align::Center));
        let ui = &mut ui;
        let (mark, _) = ui.allocate_exact_size(egui::vec2(64.0, 64.0), egui::Sense::hover());
        draw_logo(ui, mark);
        ui.add_space(10.0);
        ui.label(egui::RichText::new("Drop a picture here").size(20.0).color(TEXT));
        ui.label(egui::RichText::new("PNG, JPEG, WebP, HEIC and more become clean vector graphics.").size(13.0).color(DIM));
        ui.add_space(10.0);
        if strong_button(ui, "Open a picture\u{2026}", 200.0).clicked() {
            self.open_dialog();
        }
        ui.add_space(4.0);
        ui.label(egui::RichText::new("Ctrl+O opens, Ctrl+V pastes").size(11.5).color(DIM));
        let mut pick = None;
        if !recent.is_empty() {
            ui.add_space(12.0);
            ui.label(egui::RichText::new("Recent").size(11.5).color(DIM));
            ui.spacing_mut().item_spacing.y = 2.0;
            for path in &recent {
                let short = |p: &PathBuf| p.file_name().unwrap_or_default().to_string_lossy().to_string();
                let twins = recent.iter().filter(|p| short(p) == short(path)).count() > 1;
                let folder = path.parent().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().to_string());
                let name = match folder.filter(|_| twins) {
                    Some(f) => format!("{}  \u{00b7}  {f}", short(path)),
                    None => short(path),
                };
                let button = egui::Button::new(egui::RichText::new(name).size(12.5).color(TEXT))
                    .fill(egui::Color32::TRANSPARENT)
                    .stroke(egui::Stroke::NONE)
                    .min_size(egui::vec2(0.0, 24.0))
                    .wrap(false);
                if ui.add(button).on_hover_text(path.display().to_string()).clicked() {
                    pick = Some(path.clone());
                }
            }
        }
        if let Some(path) = pick {
            self.open_path(&path);
        } else if response.clicked() {
            self.open_dialog();
        }
    }
}

fn dashed_frame(painter: &egui::Painter, rect: egui::Rect, colour: egui::Color32) {
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom(), rect.left_top()];
    painter.extend(egui::Shape::dashed_line(&corners, egui::Stroke::new(1.5f32, colour), 7.0, 6.0));
}

fn paint_seam(painter: &egui::Painter, full: egui::Rect, x: f32) {
    let white = egui::Color32::from_white_alpha(220);
    painter.rect_filled(egui::Rect::from_x_y_ranges(x - 1.0..=x + 1.0, full.y_range()), 0.0, white);
    let handle = egui::pos2(x, full.center().y);
    painter.circle(handle, 15.0, PANEL, egui::Stroke::new(1.5f32, white));
    for dir in [-1.0f32, 1.0] {
        let points = [(7.0, 0.0), (2.0, -4.0), (2.0, 4.0)].map(|(dx, dy)| handle + egui::vec2(dir * dx, dy));
        painter.add(egui::Shape::convex_polygon(points.to_vec(), TEXT, egui::Stroke::NONE));
    }
}

/// A word in the upper corner that says what this pane shows.
fn caption(ui: &egui::Ui, pane: egui::Rect, text: &str, right: bool) {
    let painter = ui.painter_at(pane);
    let galley = painter.layout_no_wrap(text.to_string(), egui::FontId::proportional(11.5), TEXT);
    let size = galley.size() + egui::vec2(16.0, 8.0);
    let min = if right { pane.right_top() + egui::vec2(-size.x - 12.0, 12.0) } else { pane.min + egui::vec2(12.0, 12.0) };
    let plate = egui::Rect::from_min_size(min, size);
    painter.rect_filled(plate, size.y / 2.0, PANEL.gamma_multiply(0.92));
    painter.galley(plate.min + egui::vec2(8.0, 4.0), galley, TEXT);
}
