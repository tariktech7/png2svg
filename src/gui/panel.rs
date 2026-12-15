//! The column on the right: colours first, then the few settings that matter.

use super::*;

impl EditorApp {
    pub(super) fn side_panel(&mut self, ctx: &egui::Context) {
        // The column is the user's to size: its edge drags, a double click puts
        // the width back, and the width stays for the next start. egui keeps the
        // dragged width of a panel under its id and does not let anyone write
        // it, so the reset moves to a fresh id.
        let id = egui::Id::new(("props", self.panel_epoch));
        let shown = egui::SidePanel::right(id)
            .resizable(true)
            .default_width(self.panel_width)
            .width_range(crate::window::MIN_PANEL_WIDTH..=crate::window::MAX_PANEL_WIDTH)
            .frame(egui::Frame::none().fill(PANEL))
            .show(ctx, |ui| {
                // The margin sits on an inner frame: a margin on the panel's own
                // frame leaves the scroll area at the full width.
                let margin = egui::Margin { left: 14.0, right: 4.0, top: 8.0, bottom: 0.0 };
                egui::Frame::none().inner_margin(margin).show(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        // Room for the scroll bar, set here and not around the
                        // scroll area: a narrower frame would make the column
                        // shrink every frame.
                        ui.set_max_width((ui.available_width() - 12.0).max(120.0));
                        if self.editor.is_none() {
                            self.welcome(ui);
                        } else {
                            self.palette_section(ui);
                            self.kind_section(ui);
                            self.shape_section(ui);
                            self.export_section(ui);
                            self.print_section(ui);
                            self.check_section(ui);
                        }
                        ui.add_space(18.0);
                    });
                });
            });
        let rect = shown.response.rect;
        let hot = ctx.pointer_hover_pos().map_or(false, |p| (p.x - rect.left()).abs() <= 4.0 && rect.y_range().contains(p.y));
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::new("panel-grab"));
        ctx.layer_painter(layer).line_segment(
            [rect.left_top(), rect.left_bottom()],
            if hot { egui::Stroke::new(2.0f32, ACCENT) } else { egui::Stroke::new(1.0f32, LINE) },
        );
        if hot {
            ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        let reset = hot && ctx.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary));
        if reset {
            self.panel_width = crate::window::START_PANEL_WIDTH;
            self.panel_epoch = self.panel_epoch.wrapping_add(1);
        }
        let width = rect.width();
        if !reset && width.is_finite() && (width - self.panel_width).abs() > 0.5 {
            self.panel_width = width.clamp(crate::window::MIN_PANEL_WIDTH, crate::window::MAX_PANEL_WIDTH);
        }
    }

    /// Nothing is open: say what will be here.
    fn welcome(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.label(egui::RichText::new("How it works").size(14.0).color(TEXT));
        ui.add_space(4.0);
        for (title, text) in [
            ("Open a picture", "The settings are picked for it, and the SVG is there right away."),
            ("Tidy the colours", "Click a colour, Ctrl+click more, then merge or remove them."),
            ("Export", "Ctrl+S writes the SVG next to the picture."),
        ] {
            ui.label(egui::RichText::new(title).size(13.0).color(TEXT));
            ui.label(egui::RichText::new(text).size(12.0).color(DIM));
            ui.add_space(6.0);
        }
    }

    /// What kind of picture this is. One click, and everything below fits it.
    fn kind_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "Kind of picture", true, |ui| {
            let auto = self.auto_active();
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            let third = (ui.available_width() - 12.0) / 3.0;
            let mut chosen = None;
            egui::Grid::new("kinds").spacing([6.0, 6.0]).min_col_width(third).show(ui, |ui| {
                if choice(ui, "Auto", auto && self.cfg.preset.is_none(), third)
                    .on_hover_text("Look at the picture and pick the settings for it. Every new picture gets its own.")
                    .clicked()
                {
                    self.apply_auto();
                }
                for (i, (kind, name, hint)) in [
                    (PresetKind::Logo, "Logo", "Few colours, sharp corners"),
                    (PresetKind::Icon, "Icon", "Very few colours, small details cleaned up"),
                    (PresetKind::Photo, "Photo", "Many colours and smooth shading"),
                    (PresetKind::Scan, "Scan", "Black on white, straight lines, small file"),
                    (PresetKind::Lineart, "Line art", "One ink colour, no background"),
                ]
                .into_iter()
                .enumerate()
                {
                    if i == 2 {
                        ui.end_row();
                    }
                    if choice(ui, name, self.cfg.preset == Some(kind), third).on_hover_text(hint).clicked() {
                        chosen = Some(kind);
                    }
                }
            });
            if let Some(kind) = chosen {
                self.apply_preset(kind);
            }
            if let Some(plan) = self.plan.filter(|_| auto) {
                ui.label(egui::RichText::new(format!("Auto: {}", plan.describe())).size(11.5).color(DIM));
            }
        });
    }

    fn shape_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "Shape", true, |ui| {
            let cfg = &mut self.cfg;
            let mut changed = false;
            changed |= slider_row(
                ui,
                "Smoothing",
                "How far a curve may leave the picture. Left is exact, right is calm with fewer points.",
                &mut cfg.fit_error,
                0.1,
                3.0,
                2,
                " px",
            );
            changed |= slider_row(
                ui,
                "Round corners",
                "Turns sharper than this stay corners. Move it right when corners should become curves.",
                &mut cfg.corner_deg,
                10.0,
                120.0,
                0,
                "\u{00b0}",
            );
            changed |= slider_row(
                ui,
                "Drop specks up to",
                "Areas smaller than this join what is around them.",
                &mut cfg.min_area,
                1.0,
                200.0,
                0,
                " px",
            );
            changed |= ui
                .checkbox(&mut cfg.gradients, egui::RichText::new("Smooth shading").size(12.5))
                .on_hover_text("Shaded areas become gradients instead of flat steps")
                .changed();

            let mut again = false;
            egui::CollapsingHeader::new(egui::RichText::new("More").size(12.5).color(DIM)).show(ui, |ui| {
                let spline = matches!(cfg.fit, crate::cli::FitMode::Spline);
                let items = [
                    ("Curves", "Smooth curves along the edges"),
                    ("Straight lines", "Only straight lines: for plotters and a low-poly look"),
                ];
                if let Some(i) = segmented(ui, &items, !spline as usize) {
                    cfg.fit = [crate::cli::FitMode::Spline, crate::cli::FitMode::Polygon][i];
                    changed = true;
                }
                if !spline {
                    let hint = "How far a straight line may leave the edge";
                    changed |= slider_row(ui, "Line tolerance", hint, &mut cfg.tolerance, 0.0, 6.0, 2, " px");
                }
                let hint = "Closes hairlines between neighbours that some viewers show. 0 turns it off.";
                changed |= slider_row(ui, "Overlap", hint, &mut cfg.seam_cover, 0.0, 1.5, 2, " px");
                let hint = "Evens out grain and JPEG blocks before tracing. Edges stay sharp.";
                let mut noise = self.denoise;
                slider_row(ui, "Remove noise", hint, &mut noise, 0.0, 4.0, 1, "");
                let hint = "Traces an enlarged copy. Helps tiny pictures, costs time.";
                let mut size = self.upscale as f64;
                slider_row(ui, "Enlarge first", hint, &mut size, 1.0, 4.0, 0, "x");
                let size = size.round() as u32;
                if noise != self.denoise || size != self.upscale {
                    (self.denoise, self.upscale) = (noise, size);
                    self.prepare_changed = true;
                }
                // These two read the picture again, so they wait for the hand to
                // let go.
                again = self.prepare_changed && !ui.input(|i| i.pointer.any_down());
            });
            if changed {
                // The sliders hold pixels of the picture; the trace runs on the
                // prepared copy.
                self.trace_cfg = crate::pipeline::scale_cfg(&self.cfg, self.upscale);
                self.render();
            }
            if again {
                self.prepare_changed = false;
                if self.confirm_rebuild("This setting") {
                    self.rebuild("The picture was read again.".to_string());
                } else {
                    (self.denoise, self.upscale) = (self.cfg.denoise, self.cfg.upscale);
                }
            }
        });
    }

    fn export_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "Export", true, |ui| {
            stat_row(ui, "File size", &size_text(self.svg.len()), false);
            stat_row(ui, "Paths", &self.geometry.rings.to_string(), false);
            let wide = ui.available_width();
            let half = (wide - 6.0) / 2.0;
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            if strong_button(ui, "Export SVG", wide).on_hover_text("Next to the picture (Ctrl+S)").clicked() {
                self.quick_export();
            }
            ui.horizontal(|ui| {
                if quiet_button(ui, "Export as\u{2026}", half).on_hover_text("Ctrl+E").clicked() {
                    self.export();
                }
                if quiet_button(ui, "Copy SVG", half)
                    .on_hover_text("As text, for an editor or a web page (Ctrl+Shift+C)")
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    self.copy_svg(&ctx);
                }
            });
            ui.add_space(2.0);
            let items = [
                ("Readable", "Plain numbers, easy to edit by hand"),
                ("Small", "Short relative numbers"),
                ("Smallest", "Every shorthand there is. Looks the same."),
            ];
            if let Some(pick) = segmented(ui, &items, self.cfg.optimize as usize) {
                self.cfg.optimize = pick as u8;
                self.trace_cfg.optimize = self.cfg.optimize;
                self.render();
            }
        });
    }

    /// The picture as a printable solid: one object, every colour area its own
    /// raised surface.
    fn print_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "3D print", false, |ui| {
            slider_row(ui, "Thickness", "The whole plate", &mut self.stl_thickness, 0.4, 10.0, 1, " mm");
            slider_row(ui, "Width", "The printed width", &mut self.stl_width, 10.0, 400.0, 1, " mm");
            let keep = ui
                .checkbox(&mut self.stl_keep, egui::RichText::new("Keep proportions").size(12.5))
                .on_hover_text("The height follows the picture. Without it the model is stretched.");
            let (_, natural) = self.print_size();
            if keep.changed() && self.stl_keep {
                self.stl_height = natural;
            }
            if self.stl_keep {
                stat_row(ui, "Height", &format!("{natural:.1} mm"), false);
            } else {
                slider_row(ui, "Height", "The printed height", &mut self.stl_height, 10.0, 400.0, 1, " mm");
            }
            use crate::stl::BackSide::{Flat, Mirror, Through};
            let sides = [Flat, Mirror, Through];
            let items = [
                ("Flat back", "One colour on the back, like a plain plate"),
                ("Readable", "The picture again on the back, readable from behind"),
                ("Through", "The picture straight through, so it is mirrored from behind"),
            ];
            let now = sides.iter().position(|s| *s == self.stl_back).unwrap_or(0);
            if let Some(i) = segmented(ui, &items, now) {
                self.stl_back = sides[i];
            }
            ui.add_space(2.0);
            let wide = ui.available_width();
            let half = (wide - 6.0) / 2.0;
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            ui.horizontal(|ui| {
                if quiet_button(ui, "Look at it", half).on_hover_text("Drag to turn it, scroll to zoom").clicked() {
                    self.open_preview();
                }
                if quiet_button(ui, "Export STL\u{2026}", half).on_hover_text("One colour, any slicer").clicked() {
                    self.export_stl();
                }
            });
            if quiet_button(ui, "Export 3MF with colours\u{2026}", wide)
                .on_hover_text("One part per colour: the slicer knows the colours")
                .clicked()
            {
                self.export_3mf();
            }
        });
    }

    /// How close the result is, and the places that look worst. A click on one
    /// of them jumps there.
    fn check_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "Check", false, |ui| {
            let g = self.geometry;
            let q = self.quality.clone();
            if q.checked > 0 {
                let same = format!("{:.1} %", (1.0 - q.off_share) * 100.0);
                stat_row(ui, "Looks like the original", &same, q.off_share > 0.1);
                stat_row(ui, "Average difference", &format!("{:.1} of 255", q.mean_error), q.mean_error > 24.0);
            }
            stat_row(ui, "Curves", &g.segments.to_string(), false);
            if g.self_crossings > 0 {
                stat_row(ui, "Curves that cross themselves", &g.self_crossings.to_string(), true);
            }
            stat_row(ui, "Time to draw", &format!("{} ms", self.last_ms), false);
            if q.checked == 0 {
                return;
            }
            ui.add_space(4.0);
            if q.spots.is_empty() {
                ui.label(egui::RichText::new("No place stands out.").size(12.0).color(DIM));
                return;
            }
            ui.label(egui::RichText::new("Places that differ most").size(12.0).color(DIM));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                for (i, s) in q.spots.iter().enumerate() {
                    let hint = format!("Jump to it. Off by {:.0} of 255 on average.", s.error);
                    if quiet_button(ui, &format!("{}", i + 1), 32.0).on_hover_text(hint).clicked() {
                        self.spot = Some((s.x as f32, s.y as f32));
                        self.spot_pending = true;
                        self.view = ViewMode::Split;
                    }
                }
                if self.spot.is_some() && link(ui, "Done").clicked() {
                    self.spot = None;
                    self.fit_pending = true;
                }
            });
        });
    }
}

pub(super) fn size_text(bytes: usize) -> String {
    match bytes {
        0..=10_239 => format!("{:.1} KB", bytes as f64 / 1024.0),
        10_240..=1_048_575 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}
