//! The controls everything is built from.

use super::colours::paint_of;
use super::*;
use crate::image::Rgba;

/// A drawn shape per tool: the default font has no icons.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Icon {
    /// A colour: a drop.
    Drop,
    /// One area: a dashed box.
    Area,
    /// The transparent area at the edge: a frame with a checkerboard.
    Background,
}

/// A tool: its shape and its name under it.
pub(super) fn rail_button(ui: &mut egui::Ui, icon: Icon, name: &str, on: bool, enabled: bool) -> egui::Response {
    let lines = name.lines().count() as f32;
    let size = egui::vec2(ui.available_width(), 40.0 + 12.0 * lines);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let hot = response.hovered() && enabled;
    let fill = match (on, hot) {
        (true, _) => ACCENT_DIM,
        (_, true) => CARD,
        _ => egui::Color32::TRANSPARENT,
    };
    let ink = if !enabled { FAINT.gamma_multiply(0.6) } else if on || hot { TEXT } else { DIM };
    ui.painter().rect_filled(rect, 9.0, fill);
    let top = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 38.0));
    draw_icon(ui.painter(), top, icon, ink);
    for (i, line) in name.lines().enumerate() {
        ui.painter().text(
            egui::pos2(rect.center().x, rect.top() + 41.0 + 12.0 * i as f32),
            egui::Align2::CENTER_CENTER,
            line,
            egui::FontId::proportional(11.0),
            ink,
        );
    }
    response
}

/// Draw an icon into a box, in a single colour.
pub(super) fn draw_icon(painter: &egui::Painter, rect: egui::Rect, icon: Icon, colour: egui::Color32) {
    let centre = rect.center();
    let p = |x: f32, y: f32| centre + egui::vec2(x, y);
    let stroke = egui::Stroke::new(1.7_f32, colour);
    let curve = |points: [egui::Pos2; 4], steps: usize| -> Vec<egui::Pos2> {
        (0..=steps)
            .map(|i| {
                let t = i as f32 / steps as f32;
                let u = 1.0 - t;
                let k = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                let sum = |f: fn(&egui::Pos2) -> f32| points.iter().zip(k).map(|(p, k)| f(p) * k).sum();
                egui::pos2(sum(|p| p.x), sum(|p| p.y))
            })
            .collect()
    };
    match icon {
        Icon::Drop => {
            let (tip, low) = (p(0.0, -9.5), p(0.0, 8.5));
            let mut line = curve([tip, p(2.0, -5.0), p(7.5, 0.0), p(6.5, 4.0)], 8);
            line.extend(curve([p(6.5, 4.0), p(5.5, 7.5), p(2.5, 8.5), low], 8));
            let left: Vec<egui::Pos2> =
                line.iter().rev().map(|q| egui::pos2(2.0 * centre.x - q.x, q.y)).collect();
            line.extend(left);
            painter.add(egui::Shape::closed_line(line, stroke));
            painter.add(egui::Shape::line(curve([p(-3.2, 3.0), p(-3.0, 5.0), p(-1.5, 5.6), p(0.0, 5.6)], 6), stroke));
        }
        Icon::Area => {
            let r = egui::Rect::from_center_size(centre, egui::vec2(17.0, 17.0));
            let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
            painter.extend(egui::Shape::dashed_line(&corners, stroke, 3.2, 2.5));
            painter.circle_filled(centre, 2.4, colour);
        }
        Icon::Background => {
            painter.rect_stroke(egui::Rect::from_center_size(centre, egui::vec2(18.0, 18.0)), 2.5, stroke);
            for (x, y) in [(-4.2, -4.2), (4.2, 4.2)] {
                painter.rect_filled(egui::Rect::from_center_size(p(x, y), egui::vec2(7.6, 7.6)), 0.0, colour);
            }
        }
    }
}

/// The mark of the program, made for exactly the pixels it covers.
pub(super) fn draw_logo(ui: &egui::Ui, rect: egui::Rect) {
    let side = ((rect.width() * ui.ctx().pixels_per_point()).round() as usize).max(1);
    let id = egui::Id::new(("logo", side));
    let kept = ui.data(|d| d.get_temp::<egui::TextureHandle>(id));
    let tex = kept.or_else(|| {
        let logo = crate::decode::decode_image(if side < 64 { LOGO_SMALL } else { LOGO }).ok()?;
        let view = crate::preview::View { width: side, height: side, scale: side as f64 / logo.width as f64, x: 0.0, y: 0.0 };
        let image = egui::ColorImage::from_rgba_unmultiplied([side, side], &crate::preview::sample(&logo, &view));
        let tex = ui.ctx().load_texture("logo", image, egui::TextureOptions::LINEAR);
        ui.data_mut(|d| d.insert_temp(id, tex.clone()));
        Some(tex)
    });
    if let Some(tex) = tex {
        let whole = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().image(tex.id(), rect, whole, egui::Color32::WHITE);
    }
}

/// A colour as a small tile.
pub(super) fn swatch(ui: &egui::Ui, rect: egui::Rect, colour: Rgba, hot: bool) {
    let painter = ui.painter();
    let round = (rect.height() * 0.2).min(7.0);
    painter.rect_filled(rect, round, paint_of(colour));
    let line = if hot {
        egui::Stroke::new(2.0f32, egui::Color32::WHITE)
    } else {
        egui::Stroke::new(1.0f32, egui::Color32::from_white_alpha(36))
    };
    painter.rect_stroke(rect, round, line);
}

pub(super) fn tick(painter: &egui::Painter, at: egui::Pos2, colour: egui::Color32) {
    let points = [(-5.0, 0.5), (-1.5, 4.0), (5.0, -4.0)].map(|(x, y)| at + egui::vec2(x, y));
    painter.add(egui::Shape::line(points.to_vec(), egui::Stroke::new(2.2f32, colour)));
}

/// A button with its word in the middle. `wide` is the least width.
fn button(ui: &mut egui::Ui, text: &str, wide: f32, ink: egui::Color32, fill: egui::Color32) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(12.5), ink);
    // Beside others a word may come close to the sides, but not touch them.
    let width = if wide > 0.0 { wide.max(galley.size().x + 8.0) } else { galley.size().x + 22.0 };
    let (rect, r) = ui.allocate_exact_size(egui::vec2(width, ROW), egui::Sense::click());
    let faded = if ui.is_enabled() { 1.0 } else { 0.4 };
    let lift = |c: egui::Color32| {
        let up = |v: u8| v.saturating_add(if r.is_pointer_button_down_on() { 4 } else { 16 });
        if r.hovered() { egui::Color32::from_rgba_premultiplied(up(c.r()), up(c.g()), up(c.b()), c.a()) } else { c }
    };
    ui.painter().rect_filled(rect, RADIUS, lift(fill).gamma_multiply(faded));
    if r.has_focus() {
        ui.painter().rect_stroke(rect, RADIUS, egui::Stroke::new(1.5f32, TEXT));
    }
    let at = rect.center() - galley.size() / 2.0;
    ui.painter().galley_with_override_text_color(at, galley, ink.gamma_multiply(faded));
    r
}

/// The one thing to do next.
pub(super) fn strong_button(ui: &mut egui::Ui, text: &str, wide: f32) -> egui::Response {
    button(ui, text, wide, egui::Color32::WHITE, ACCENT)
}

pub(super) fn danger_button(ui: &mut egui::Ui, text: &str, wide: f32) -> egui::Response {
    button(ui, text, wide, egui::Color32::from_rgb(255, 190, 190), egui::Color32::from_rgb(92, 42, 48))
}

pub(super) fn quiet_button(ui: &mut egui::Ui, text: &str, wide: f32) -> egui::Response {
    button(ui, text, wide, TEXT, CARD_HOVER)
}

pub(super) fn small_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let text = egui::RichText::new(text).size(12.0).color(DIM);
    ui.add(egui::Button::new(text).min_size(egui::vec2(26.0, 24.0)).stroke(egui::Stroke::NONE))
}

/// One of several tiles, of which one is on.
pub(super) fn choice(ui: &mut egui::Ui, text: &str, on: bool, wide: f32) -> egui::Response {
    let (ink, fill) = if on { (egui::Color32::WHITE, ACCENT) } else { (TEXT, CARD) };
    button(ui, text, wide, ink, fill)
}

/// A word to click.
pub(super) fn link(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(12.0), ACCENT);
    let (rect, r) = ui.allocate_exact_size(galley.size() + egui::vec2(4.0, 6.0), egui::Sense::click());
    let colour = if r.hovered() { TEXT } else { ACCENT };
    ui.painter().galley_with_override_text_color(rect.min + egui::vec2(2.0, 3.0), galley, colour);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Where the open state of one section lives. The plain title, so the app can
/// seed it at start and read it back when it saves the window.
pub(super) fn section_id(title: &str) -> egui::Id {
    egui::Id::new(("panel-section", title))
}

/// A part of the column that folds: one row with a chevron and a title.
pub(super) fn section<R>(
    ui: &mut egui::Ui,
    title: &str,
    default_open: bool,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    let id = section_id(title);
    let mut open: bool = ui.data(|d| d.get_temp(id)).unwrap_or(default_open);
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 32.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let painter = ui.painter();
        if hovered {
            painter.rect_filled(
                rect.shrink2(egui::vec2(2.0, 2.0)),
                RADIUS,
                CARD.gamma_multiply(0.55),
            );
        }
        let (cx, cy) = (rect.left() + 8.0, rect.center().y);
        let stroke = egui::Stroke::new(1.6f32, if hovered { TEXT } else { DIM });
        if open {
            painter.line_segment(
                [egui::pos2(cx, cy - 2.0), egui::pos2(cx + 4.0, cy + 2.0)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(cx + 4.0, cy + 2.0), egui::pos2(cx + 8.0, cy - 2.0)],
                stroke,
            );
        } else {
            painter.line_segment(
                [egui::pos2(cx, cy - 4.0), egui::pos2(cx + 4.0, cy)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(cx + 4.0, cy), egui::pos2(cx, cy + 4.0)],
                stroke,
            );
        }
        painter.text(
            egui::pos2(rect.left() + 22.0, cy),
            egui::Align2::LEFT_CENTER,
            title,
            egui::FontId::proportional(13.0),
            TEXT,
        );
        painter.line_segment(
            [
                egui::pos2(rect.left(), rect.bottom()),
                egui::pos2(rect.right(), rect.bottom()),
            ],
            egui::Stroke::new(1.0f32, LINE),
        );
    }
    if response.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    if open {
        ui.add_space(8.0);
        let out = add(ui);
        ui.add_space(4.0);
        Some(out)
    } else {
        None
    }
}

/// A slider as wide as the column, close to the words above it.
pub(super) fn wide_slider(ui: &mut egui::Ui, slider: egui::Slider) -> egui::Response {
    ui.add_space(-4.0);
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 18.0;
        ui.spacing_mut().slider_width = ui.available_width();
        ui.add(slider.show_value(false))
    })
    .inner
}

/// Name and value on one line, the slider under it.
pub(super) fn slider_row(
    ui: &mut egui::Ui,
    label: &str,
    hint: &str,
    value: &mut f64,
    min: f64,
    max: f64,
    decimals: usize,
    suffix: &str,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label).size(12.5).color(TEXT)).on_hover_text(hint);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let box_ = egui::DragValue::new(value)
                .speed(((max - min) / 200.0).max(0.01))
                .clamp_range(min..=max)
                .fixed_decimals(decimals)
                .suffix(suffix);
            changed |= ui.add(box_).changed();
        });
    });
    let mut shown = *value as f32;
    if wide_slider(ui, egui::Slider::new(&mut shown, min as f32..=max as f32)).on_hover_text(hint).changed() {
        *value = shown as f64;
        changed = true;
    }
    changed
}

/// A read-only row: the name in dim, the value on the right.
pub(super) fn stat_row(ui: &mut egui::Ui, label: &str, value: &str, loud: bool) {
    // Painted, not laid out: a nested layout adds one item gap at the end and
    // the value then stands past the edge every other row follows.
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 20.0),
        egui::Sense::hover(),
    );
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let value_colour = if loud { WARN } else { TEXT };
    let value_font = egui::FontId::monospace(12.0);
    // The value keeps its right edge at every column width. Only a value wider
    // than the whole row is trimmed, and then with an ellipsis, never cut.
    let mut value_galley =
        painter.layout_no_wrap(value.to_owned(), value_font.clone(), value_colour);
    if value_galley.size().x > rect.width() {
        value_galley = painter.layout_job(fit_one_line(
            value,
            value_font,
            value_colour,
            rect.width(),
        ));
    }
    let value_left = rect.right() - value_galley.size().x;
    // The name gives way first: a long file name must not push the value out.
    let room = (value_left - rect.left() - 8.0).max(0.0);
    if room >= 10.0 {
        let name = painter.layout_job(fit_one_line(
            label,
            egui::FontId::proportional(12.0),
            DIM,
            room,
        ));
        painter.galley(
            egui::pos2(rect.left(), rect.center().y - name.size().y / 2.0),
            name,
            DIM,
        );
    }
    painter.galley(
        egui::pos2(value_left, rect.center().y - value_galley.size().y / 2.0),
        value_galley,
        value_colour,
    );
}

/// One line of text that stops at `width` with an ellipsis instead of running
/// under the edge of a narrow column.
pub(super) fn fit_one_line(
    text: &str,
    font: egui::FontId,
    colour: egui::Color32,
    width: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, colour);
    job.wrap = egui::text::TextWrapping {
        max_width: width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('\u{2026}'),
        ..Default::default()
    };
    job
}

const SEGMENT_FONT_SIZE: f32 = 12.0;
const SEGMENT_PADDING_X: f32 = 18.0;
const SEGMENT_HEIGHT: f32 = 24.0;
const SEGMENT_GAP: f32 = 2.0;
const SEGMENT_MARGIN: f32 = 2.0;

pub(super) fn segmented_size(ui: &egui::Ui, items: &[(&str, &str)]) -> egui::Vec2 {
    let segments: f32 = items.iter().map(|(label, _)| {
        let word = ui.painter().layout_no_wrap(
            label.to_string(),
            egui::FontId::proportional(SEGMENT_FONT_SIZE),
            DIM,
        );
        word.size().x + SEGMENT_PADDING_X
    }).sum();
    egui::vec2(
        segments + SEGMENT_GAP * items.len().saturating_sub(1) as f32 + 2.0 * SEGMENT_MARGIN,
        ui.spacing().interact_size.y.max(SEGMENT_HEIGHT) + 2.0 * SEGMENT_MARGIN,
    )
}

/// One choice out of a few, drawn as one connected control.
pub(super) fn segmented(ui: &mut egui::Ui, items: &[(&str, &str)], current: usize) -> Option<usize> {
    let mut picked = None;
    egui::Frame::none().fill(CARD).rounding(RADIUS).inner_margin(egui::Margin::same(SEGMENT_MARGIN)).show(ui, |ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::splat(SEGMENT_GAP);
        ui.horizontal(|ui| {
            for (i, (label, hint)) in items.iter().enumerate() {
                let on = i == current;
                let font = egui::FontId::proportional(SEGMENT_FONT_SIZE);
                let ink = if on { egui::Color32::WHITE } else { DIM };
                let word = ui.painter().layout_no_wrap(label.to_string(), font, ink);
                let size = egui::vec2(word.size().x + SEGMENT_PADDING_X, SEGMENT_HEIGHT);
                let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click());
                if on {
                    ui.painter().rect_filled(rect, RADIUS - 2.0, ACCENT);
                }
                let ink = if r.hovered() && !on { TEXT } else { ink };
                ui.painter().galley_with_override_text_color(rect.center() - word.size() / 2.0, word, ink);
                if r.on_hover_text(*hint).clicked() && !on {
                    picked = Some(i);
                }
            }
        });
    });
    picked
}

/// Menus read as words, not as buttons: the bar stays quiet until the pointer
/// arrives.
pub(super) fn flat_menu_style(ui: &mut egui::Ui) {
    let v = ui.visuals_mut();
    v.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
    v.widgets.inactive.bg_fill = egui::Color32::TRANSPARENT;
    v.widgets.inactive.bg_stroke = egui::Stroke::NONE;
    v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0f32, DIM);
    v.widgets.hovered.weak_bg_fill = CARD;
    v.widgets.hovered.bg_fill = CARD;
    v.widgets.hovered.bg_stroke = egui::Stroke::NONE;
    v.widgets.hovered.fg_stroke = egui::Stroke::new(1.0f32, TEXT);
    v.widgets.active.weak_bg_fill = CARD;
    v.widgets.active.bg_fill = CARD;
    v.widgets.active.fg_stroke = egui::Stroke::new(1.0f32, TEXT);
}

/// One item of a menu: the label, its key on the right, a hint on hover.
pub(super) fn menu_item(
    ui: &mut egui::Ui,
    label: &str,
    shortcut: &str,
    hint: &str,
    enabled: bool,
) -> bool {
    let button = egui::Button::new(
        egui::RichText::new(label)
            .size(13.0)
            .color(if enabled { TEXT } else { FAINT }),
    )
    .shortcut_text(egui::RichText::new(shortcut).size(11.0).color(FAINT))
    .fill(egui::Color32::TRANSPARENT)
    .min_size(egui::vec2(232.0, 26.0));
    let response = ui.add_enabled(enabled, button);
    if hint.is_empty() {
        response.clicked()
    } else {
        response.on_hover_text(hint).clicked()
    }
}

/// A small arrow for the history buttons: a line and a head.
pub(super) fn history_button(ui: &mut egui::Ui, back: bool, enabled: bool, hint: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::click());
    let hovered = response.hovered() && enabled;
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if hovered {
            painter.rect_filled(rect, RADIUS, CARD);
        }
        let colour = if !enabled {
            FAINT.gamma_multiply(0.7)
        } else if hovered {
            TEXT
        } else {
            DIM
        };
        let y = rect.center().y;
        let (x0, x1) = (rect.left() + 8.0, rect.right() - 8.0);
        painter.line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], egui::Stroke::new(1.6f32, colour));
        let head_x = if back { x0 } else { x1 };
        let dir = if back { 1.0 } else { -1.0 };
        painter.line_segment(
            [egui::pos2(head_x, y), egui::pos2(head_x + 4.0 * dir, y - 4.0)],
            egui::Stroke::new(1.6f32, colour),
        );
        painter.line_segment(
            [egui::pos2(head_x, y), egui::pos2(head_x + 4.0 * dir, y + 4.0)],
            egui::Stroke::new(1.6f32, colour),
        );
    }
    response.on_hover_text(hint).clicked() && enabled
}

pub(super) fn apply_style(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals = {
        let mut v = egui::Visuals::dark();
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.extreme_bg_color = BG;
        v.faint_bg_color = CARD;
        v.widgets.inactive.bg_fill = CARD;
        v.widgets.inactive.weak_bg_fill = CARD;
        v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0f32, LINE);
        v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0f32, TEXT);
        v.widgets.hovered.bg_fill = egui::Color32::from_rgb(42, 48, 58);
        v.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(42, 48, 58);
        v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0f32, ACCENT);
        v.widgets.active.bg_fill = ACCENT;
        v.selection.bg_fill = ACCENT.linear_multiply(0.45);
        v.selection.stroke = egui::Stroke::new(1.0f32, TEXT);
        v.window_stroke = egui::Stroke::new(1.0f32, LINE);
        // The title bar of a window is the window, not a grey strip on it.
        v.widgets.open.weak_bg_fill = PANEL;
        v
    };
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.slider_width = 160.0;
    style.spacing.indent = 14.0;
    style.spacing.interact_size.y = ROW;
    style.spacing.scroll.bar_width = 10.0;
    // A thin rail and a small handle: the default rail is a heavy bar with a
    // big knob, and seven of them in a column shout.
    style.spacing.slider_rail_height = 4.0;
    style.visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0f32, TEXT);
    style.visuals.window_rounding = egui::Rounding::same(10.0);
    style.visuals.menu_rounding = egui::Rounding::same(10.0);
    style.visuals.widgets.noninteractive.rounding = egui::Rounding::same(RADIUS);
    style.visuals.widgets.inactive.rounding = egui::Rounding::same(RADIUS);
    style.visuals.widgets.hovered.rounding = egui::Rounding::same(RADIUS);
    style.visuals.widgets.active.rounding = egui::Rounding::same(RADIUS);
    style.visuals.widgets.open.rounding = egui::Rounding::same(RADIUS);
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::proportional(13.5),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::proportional(13.0),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::proportional(11.5),
    );
    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::proportional(15.0),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        egui::FontId::monospace(12.5),
    );
    ctx.set_style(style);
}
