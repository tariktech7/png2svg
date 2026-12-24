//! The bars around the stage: title row with the menus, tools, status line, the
//! help windows and the keyboard.

use super::*;

const COFFEE_URL: &str = "https://paypal.me/TarikCiftci";

impl EditorApp {
    /// What Undo and Redo would do right now: the names of the steps.
    fn undo_state(&self) -> (Option<&'static str>, Option<&'static str>) {
        match &self.editor {
            Some(e) => (e.undo_name(), e.redo_name()),
            None => (None, None),
        }
    }

    pub(super) fn top_bar(&mut self, ctx: &egui::Context) {
        const GROUP_GAP: f32 = 24.0;
        let frame = egui::Frame::none().fill(PANEL).inner_margin(egui::Margin::symmetric(10.0, 0.0));
        let top = egui::TopBottomPanel::top("top").exact_height(48.0).frame(frame).show(ctx, |ui| {
            let bar = ui.max_rect();
            ui.horizontal_centered(|ui| {
                let (mark, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
                draw_logo(ui, mark);
                ui.add_space(6.0);
                ui.scope(|ui| {
                    flat_menu_style(ui);
                    self.menu_bar(ui);
                });
                let menus_end = ui.min_rect().right();

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let open = self.editor.is_some();
                    ui.add_enabled_ui(open, |ui| {
                        if strong_button(ui, &format!("Export {}", self.format_name()), 0.0)
                            .on_hover_text("Write the file next to the picture (Ctrl+S)")
                            .clicked()
                        {
                            self.quick_export();
                        }
                    });
                    ui.add_space(4.0);
                    let (undo, redo) = self.undo_state();
                    let hint = redo.map_or("Redo (Ctrl+Shift+Z)".into(), |n| format!("Redo: {n} (Ctrl+Shift+Z)"));
                    if history_button(ui, false, redo.is_some(), &hint) {
                        self.redo();
                    }
                    let hint = undo.map_or("Undo (Ctrl+Z)".into(), |n| format!("Undo: {n} (Ctrl+Z)"));
                    if history_button(ui, true, undo.is_some(), &hint) {
                        self.undo();
                    }
                    if !crate::update::store_managed() {
                        ui.add_space(GROUP_GAP - ui.spacing().item_spacing.x);
                        coffee_button(ui);
                    }
                    let actions_start = ui.min_rect().left();

                    if !open {
                        return;
                    }
                    let modes = [ViewMode::Result, ViewMode::Split, ViewMode::Side, ViewMode::Original];
                    let items = [
                        ("Result", "Only the result (1)"),
                        ("Split", "Original and result with a seam to drag (2)"),
                        ("Side by side", "Original left, result right (3)"),
                        ("Original", "The picture as it came (4). Hold O for a quick look."),
                    ];
                    let views_size = segmented_size(ui, &items);
                    let centered = egui::Rect::from_center_size(bar.center(), views_size);
                    let free = actions_start - menus_end - views_size.x;
                    let view_gap = (free / 2.0).clamp(0.0, GROUP_GAP);
                    let left_limit = menus_end + view_gap;
                    let right_limit = (actions_start - view_gap - views_size.x).max(left_limit);
                    let left = centered.left().clamp(left_limit, right_limit);
                    let views = centered.translate(egui::vec2(left - centered.left(), 0.0));
                    let mut mid = ui.child_ui(views, egui::Layout::left_to_right(egui::Align::Center));
                    let now = modes.iter().position(|m| *m == self.view).unwrap_or(0);
                    if let Some(i) = segmented(&mut mid, &items, now) {
                        self.view = modes[i];
                        self.fit_pending |= (modes[i] == ViewMode::Side) != (modes[now] == ViewMode::Side);
                    }
                    let name_start = menus_end + GROUP_GAP;
                    let room = views.left() - GROUP_GAP - name_start;
                    if room >= 16.0 {
                        let job = fit_one_line(
                            &self.document_name(),
                            egui::FontId::proportional(13.0),
                            DIM,
                            room,
                        );
                        let galley = ui.painter().layout_job(job);
                        let at = egui::pos2(name_start, bar.center().y - galley.size().y / 2.0);
                        ui.painter().galley(at, galley, DIM);
                    }
                });
            });
        });
        line_under(ctx, top.response.rect);
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let open = self.editor.is_some();
        ui.menu_button("File", |ui| {
            ui.set_min_width(250.0);
            if menu_item(ui, "Open\u{2026}", "Ctrl+O", "Open a picture: PNG, JPEG, WebP, HEIC and more", true) {
                ui.close_menu();
                self.open_dialog();
            }
            if !self.recent.is_empty() {
                let mut pick = None;
                ui.menu_button(egui::RichText::new("Open recent").size(13.0), |ui| {
                    ui.set_min_width(250.0);
                    for path in &self.recent {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        if menu_item(ui, &name, "", &path.display().to_string(), true) {
                            pick = Some(path.clone());
                        }
                    }
                });
                if let Some(path) = pick {
                    ui.close_menu();
                    self.open_path(&path);
                }
            }
            let hint = "A screenshot, a picture copied in a browser, or files copied in Explorer";
            if menu_item(ui, "Paste picture", "Ctrl+V", hint, true) {
                ui.close_menu();
                self.paste();
            }
            let hint = "Pick several pictures; each one becomes a file next to it";
            if menu_item(ui, "Convert many\u{2026}", "", hint, true) {
                ui.close_menu();
                self.pick_batch_files();
            }
            ui.separator();
            if menu_item(ui, "Open project\u{2026}", "", "Continue a saved session", true) {
                ui.close_menu();
                self.open_project();
            }
            let hint = "Picture, colours, edits and settings in one file";
            if menu_item(ui, "Save project\u{2026}", "Ctrl+Shift+S", hint, open) {
                ui.close_menu();
                self.save_project_as();
            }
            ui.separator();
            let name = format!("Export {}", self.format_name());
            if menu_item(ui, &name, "Ctrl+S", "Write the file next to the picture", open) {
                ui.close_menu();
                self.quick_export();
            }
            if menu_item(ui, "Export as\u{2026}", "Ctrl+E", "SVG, PDF, PNG, DXF, EPS or ICO, wherever you like", open) {
                ui.close_menu();
                self.export();
            }
            if menu_item(ui, "Copy picture", "Ctrl+C", "With transparency, for Word, a chat or an image editor", open) {
                ui.close_menu();
                self.copy_picture();
            }
            if menu_item(ui, "Copy SVG", "Ctrl+Shift+C", "For Figma, Inkscape, an editor or a web page", open) {
                let ctx = ui.ctx().clone();
                ui.close_menu();
                self.copy_svg(&ctx);
            }
            ui.separator();
            if menu_item(ui, "Exit", "", "", true) {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });

        ui.menu_button("Edit", |ui| {
            ui.set_min_width(250.0);
            let (undo, redo) = self.undo_state();
            let name = |what: &str, step: Option<&str>| step.map_or(what.to_string(), |s| format!("{what}: {s}"));
            if menu_item(ui, &name("Undo", undo), "Ctrl+Z", "", undo.is_some()) {
                ui.close_menu();
                self.undo();
            }
            if menu_item(ui, &name("Redo", redo), "Ctrl+Shift+Z", "", redo.is_some()) {
                ui.close_menu();
                self.redo();
            }
            ui.separator();
            let some = !self.nothing_picked();
            if menu_item(ui, "Merge", "M", "Turn everything picked into one colour", some) {
                ui.close_menu();
                self.merge();
            }
            if menu_item(ui, "Remove", "Del", "Make everything picked transparent", some) {
                ui.close_menu();
                self.remove();
            }
            if menu_item(ui, "Remove background", "G", "Everything that touches the edge", open) {
                ui.close_menu();
                self.remove_background();
            }
            ui.separator();
            if menu_item(ui, "Pick all colours", "Ctrl+A", "", open) {
                ui.close_menu();
                self.pick_all();
            }
            if menu_item(ui, "Pick nothing", "Esc", "", some) {
                ui.close_menu();
                self.clear_picks();
            }
        });

        ui.menu_button("View", |ui| {
            ui.set_min_width(250.0);
            for (mode, label, key) in [
                (ViewMode::Result, "Result", "1"),
                (ViewMode::Split, "Split", "2"),
                (ViewMode::Side, "Side by side", "3"),
                (ViewMode::Original, "Original", "4"),
            ] {
                let label = if self.view == mode { format!("{label}  \u{2022}") } else { label.to_string() };
                if menu_item(ui, &label, key, "", open) {
                    ui.close_menu();
                    self.view = mode;
                    self.fit_pending = true;
                }
            }
            ui.separator();
            if menu_item(ui, "Fit to window", "0", "", open) {
                ui.close_menu();
                self.fit_pending = true;
            }
            if menu_item(ui, "Actual size", "", "One pixel of the picture is one pixel of the screen", open) {
                ui.close_menu();
                self.actual_size();
            }
            if menu_item(ui, "Zoom in", "+", "", open) {
                self.zoom_to(self.zoom * 1.25);
            }
            if menu_item(ui, "Zoom out", "\u{2212}", "", open) {
                self.zoom_to(self.zoom / 1.25);
            }
        });

        ui.menu_button("Help", |ui| {
            ui.set_min_width(250.0);
            if menu_item(ui, "Keyboard & mouse", "F1", "", true) {
                ui.close_menu();
                self.show_help = true;
            }
            // The banner only appears when there is something new. This entry
            // asks on purpose and answers either way.
            if menu_item(ui, "Check for updates\u{2026}", "", "Ask GitHub for a newer version", true) {
                ui.close_menu();
                self.check_for_update_now(ui.ctx());
            }
            if menu_item(ui, "About png2svg", "", "", true) {
                ui.close_menu();
                self.show_about = true;
            }
        });
    }

    pub(super) fn tool_rail(&mut self, ctx: &egui::Context) {
        let open = self.editor.is_some();
        let frame = egui::Frame::none().fill(PANEL).inner_margin(egui::Margin::symmetric(6.0, 10.0));
        egui::SidePanel::left("tools").exact_width(76.0).resizable(false).frame(frame).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for (tool, icon, name, hint) in [
                (Tool::Colour, Icon::Drop, "Colours", "Click picks a colour everywhere in the picture (V)"),
                (Tool::Area, Icon::Area, "Areas", "Click picks one area, drag a box around several (A)"),
            ] {
                if rail_button(ui, icon, name, self.tool == tool, true).on_hover_text(hint).clicked() {
                    self.set_tool(tool);
                }
            }
            ui.add_space(6.0);
            if rail_button(ui, Icon::Background, "No back-\nground", false, open)
                .on_hover_text("Remove everything that touches the edge of the picture (G)")
                .clicked()
                && open
            {
                self.remove_background();
            }
        });
    }

    fn set_tool(&mut self, tool: Tool) {
        if self.tool != tool {
            self.tool = tool;
            self.clear_picks();
        }
    }

    pub(super) fn status_bar(&mut self, ctx: &egui::Context) {
        let frame = egui::Frame::none().fill(PANEL).inner_margin(egui::Margin::symmetric(12.0, 0.0));
        egui::TopBottomPanel::bottom("status").exact_height(32.0).frame(frame).show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.editor.is_some() {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        flat_menu_style(ui);
                        if small_button(ui, "Fit").on_hover_text("Fit to window (0)").clicked() {
                            self.fit_pending = true;
                        }
                        if small_button(ui, "+").on_hover_text("Zoom in (+)").clicked() {
                            self.zoom_to(self.zoom * 1.25);
                        }
                        let percent = format!("{:.0} %", self.percent());
                        if small_button(ui, &percent).on_hover_text("Click for 100 %").clicked() {
                            self.actual_size();
                        }
                        if small_button(ui, "\u{2212}").on_hover_text("Zoom out (\u{2212})").clicked() {
                            self.zoom_to(self.zoom / 1.25);
                        }
                        ui.add_space(12.0);
                        // What lies under the pointer.
                        if let Some(label) = self.hover_pixel {
                            let colour = self.colour_of(label);
                            ui.label(egui::RichText::new(colour.to_hex()).size(12.0).color(DIM));
                            ui.add_space(4.0);
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                            swatch(ui, rect, colour, false);
                            ui.add_space(10.0);
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if self.drawing.is_some() {
                            ui.add(egui::Spinner::new().size(13.0).color(ACCENT));
                            ui.add_space(4.0);
                        }
                        let colour = if self.warn.is_some() { DANGER } else { DIM };
                        let text = egui::RichText::new(&self.status).size(12.0).color(colour);
                        ui.add(egui::Label::new(text).truncate(true)).on_hover_text(&self.status);
                    });
                });
            });
        });
    }

    pub(super) fn help_window(&mut self, ctx: &egui::Context) {
        let groups: [(&str, &[(&str, &str)]); 3] = [
            (
                "Pick",
                &[
                    ("click", "a colour, in the palette or the picture"),
                    ("ctrl + click", "add one, or take it away"),
                    ("shift + click", "in the palette: everything in between"),
                    ("drag a colour", "onto another one: merge them"),
                    ("V / A", "pick colours / pick areas"),
                    ("drag", "with Areas: a box around several"),
                    ("shift + scroll", "with Areas: more or fewer neighbours"),
                    ("ctrl + A / esc", "all colours / nothing"),
                ],
            ),
            (
                "Change",
                &[
                    ("M", "merge"),
                    ("delete", "remove"),
                    ("R", "change the colour"),
                    ("S / I", "add a similar colour / pick the others"),
                    ("H", "add the areas inside"),
                    ("G", "remove the background"),
                    ("ctrl + Z", "undo, with shift: redo"),
                ],
            ),
            (
                "Look and save",
                &[
                    ("scroll", "zoom around the pointer"),
                    ("drag", "move the picture (right button: always)"),
                    ("1 2 3 4", "result, split, side by side, original"),
                    ("hold O", "a quick look at the original"),
                    ("left / right", "move the seam of the split view"),
                    ("+ / \u{2212} / 0", "zoom in / out / fit"),
                    ("ctrl + O / V", "open / paste a picture"),
                    ("ctrl + S / E", "export / export as"),
                    ("ctrl + C", "copy the picture, with shift: the SVG"),
                    ("ctrl + shift + S", "save the project"),
                ],
            ),
        ];
        egui::Window::new("Keyboard & mouse")
            .open(&mut self.show_help)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                // Two columns: one would be taller than a small window.
                let group = |ui: &mut egui::Ui, (title, rows): (&str, &[(&str, &str)])| {
                    ui.label(egui::RichText::new(title).size(13.0).strong().color(TEXT));
                    egui::Grid::new(title).num_columns(2).min_col_width(110.0).spacing([14.0, 4.0]).show(ui, |ui| {
                        for (key, action) in rows {
                            ui.label(egui::RichText::new(*key).size(12.5).color(TEXT).background_color(CARD));
                            ui.label(egui::RichText::new(*action).size(12.5).color(DIM));
                            ui.end_row();
                        }
                    });
                    ui.add_space(8.0);
                };
                let [pick, change, look] = groups;
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        group(ui, pick);
                        group(ui, change);
                    });
                    ui.add_space(18.0);
                    ui.vertical(|ui| group(ui, look));
                });
            });
    }

    pub(super) fn about_window(&mut self, ctx: &egui::Context) {
        egui::Window::new("About png2svg")
            .open(&mut self.show_about)
            .collapsible(false)
            .resizable(false)
            .default_width(320.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("png2svg").size(20.0).strong());
                let version = format!("Version {}", env!("CARGO_PKG_VERSION"));
                ui.label(egui::RichText::new(version).size(12.0).color(DIM));
                ui.add_space(10.0);
                ui.label("Turns pictures into vector graphics, on this machine.");
                ui.label("No upload, no account, no telemetry.");
                ui.add_space(10.0);
                ui.label(egui::RichText::new("MIT licence, made with Rust").size(12.0).color(DIM));
                if !crate::update::store_managed() {
                    ui.hyperlink_to("Like png2svg? Buy me a coffee", COFFEE_URL);
                }
            });
    }

    pub(super) fn shortcuts(&mut self, ctx: &egui::Context) {
        let (ctrl, shift) = ctx.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
        let pressed = |key| ctx.input(|i| i.key_pressed(key));
        // A key typed into a value box belongs to the box.
        let typing = ctx.wants_keyboard_input();
        let (mut paste, mut copy, mut copy_svg, mut question) = (false, false, false, false);
        ctx.input(|i| {
            for event in &i.events {
                match event {
                    // egui keeps the press of Ctrl+V to itself and hands out
                    // text only, so the release is what tells of a paste.
                    egui::Event::Key { key: egui::Key::V, pressed, .. } => {
                        paste |= !pressed && !self.v_down;
                        self.v_down = *pressed;
                    }
                    egui::Event::Copy => (copy, copy_svg) = (!shift, shift),
                    egui::Event::Text(text) => question |= text == "?",
                    _ => {}
                }
            }
        });
        if pressed(egui::Key::F1) || (question && !typing) {
            self.show_help = !self.show_help;
        }
        if self.loading.is_some() {
            // The picture is about to be replaced: an edit now would be lost.
            let opening = self.loading.as_ref().map_or(false, |l| l.again.is_none());
            if opening && pressed(egui::Key::Escape) {
                self.loading = None;
                self.note("Cancelled.");
            }
            return;
        }
        if typing {
            return;
        }
        if paste {
            self.paste();
            return;
        }
        if copy_svg {
            self.copy_svg(ctx);
            return;
        }
        if copy && self.editor.is_some() {
            self.copy_picture();
            return;
        }
        if ctrl {
            match () {
                _ if pressed(egui::Key::Z) && shift => self.redo(),
                _ if pressed(egui::Key::Z) => self.undo(),
                _ if pressed(egui::Key::Y) => self.redo(),
                _ if pressed(egui::Key::A) => self.pick_all(),
                _ if pressed(egui::Key::O) => self.open_dialog(),
                _ if pressed(egui::Key::E) => self.export(),
                _ if pressed(egui::Key::S) && shift => self.save_project_as(),
                _ if pressed(egui::Key::S) => self.quick_export(),
                _ => {}
            }
            return;
        }
        if self.recolour.is_some() {
            return;
        }
        for (key, view) in [
            (egui::Key::Num1, ViewMode::Result),
            (egui::Key::Num2, ViewMode::Split),
            (egui::Key::Num3, ViewMode::Side),
            (egui::Key::Num4, ViewMode::Original),
        ] {
            if pressed(key) && self.view != view {
                self.fit_pending |= view == ViewMode::Side || self.view == ViewMode::Side;
                self.view = view;
            }
        }
        if pressed(egui::Key::V) {
            self.set_tool(Tool::Colour);
        }
        if pressed(egui::Key::A) {
            self.set_tool(Tool::Area);
        }
        if pressed(egui::Key::Escape) {
            self.show_help = false;
            self.clear_picks();
        }
        if pressed(egui::Key::Plus) || pressed(egui::Key::Equals) {
            self.zoom_to(self.zoom * 1.25);
        }
        if pressed(egui::Key::Minus) {
            self.zoom_to(self.zoom / 1.25);
        }
        if pressed(egui::Key::Num0) {
            self.fit_pending = true;
        }
        // The seam takes keys as well, so it can be placed without aiming: one
        // step per press, five with Shift.
        if self.view == ViewMode::Split {
            let step = if shift { 0.1 } else { 0.02 };
            let way = pressed(egui::Key::ArrowRight) as i32 - pressed(egui::Key::ArrowLeft) as i32;
            self.wipe = (self.wipe + step * way as f32).clamp(0.03, 0.97);
        }
        if self.editor.is_none() {
            return;
        }
        if pressed(egui::Key::G) {
            self.remove_background();
        }
        if self.nothing_picked() {
            if pressed(egui::Key::M) || pressed(egui::Key::Delete) {
                self.note("Pick a colour first: click it, then Ctrl+click more.");
            }
            return;
        }
        if pressed(egui::Key::M) {
            self.merge();
        }
        if pressed(egui::Key::Delete) || pressed(egui::Key::Backspace) {
            self.remove();
        }
        if pressed(egui::Key::H) && !self.selection.is_empty() {
            self.select_holes();
        }
        if pressed(egui::Key::S) && !self.colours.is_empty() {
            self.pick_similar();
        }
        if pressed(egui::Key::I) && !self.colours.is_empty() {
            self.invert();
        }
        if let ([label], true) = (&self.colours[..], pressed(egui::Key::R)) {
            self.start_recolour(*label);
        }
    }
}

fn coffee_button(ui: &mut egui::Ui) {
    if ui
        .add(
            egui::Button::new(
                egui::RichText::new("Buy me a coffee")
                    .size(13.0)
                    .color(egui::Color32::from_rgb(240, 180, 100)),
            )
            .fill(egui::Color32::from_rgba_unmultiplied(240, 180, 100, 22))
            .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgba_unmultiplied(240, 180, 100, 90)))
            .rounding(10.0),
        )
        .on_hover_text("A gift via PayPal. Give any amount you like; nothing is unlocked, png2svg stays free.")
        .clicked()
    {
        ui.ctx().open_url(egui::OpenUrl::new_tab(COFFEE_URL));
    }
}

/// A hairline that separates the title row from the stage.
fn line_under(ctx: &egui::Context, rect: egui::Rect) {
    let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::new("title-line"));
    ctx.layer_painter(layer).hline(rect.x_range(), rect.bottom(), egui::Stroke::new(1.0f32, LINE));
}
