//! The 3D print: the solid, its preview and the files.

use super::*;

impl EditorApp {
    /// Silhouette base for a picture with transparency (removed background),
    /// matching CLI `main.rs`. `None` keeps the full rectangular plate.
    fn print_base(&self, ed: &Editor, w: usize, h: usize) -> Option<Vec<Vec<(f64, f64)>>> {
        ed.labels.iter().any(|&l| l < 0).then(|| {
            crate::stl::silhouette_rings(&crate::pipeline::silhouette(
                &ed.labels,
                &ed.palette,
                w,
                h,
                self.source.as_deref(),
                &self.trace_cfg,
            ))
        })
    }

    /// Write the print as a 3MF: the same solid, one part per colour, so the
    /// slicer knows which colour goes where without any painting.
    pub(super) fn export_3mf(&mut self) {
        self.finish_drawing();
        let Some(ed) = &self.editor else { return };
        let (w, h) = (ed.width, ed.height);
        let stem = self
            .input
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "png2svg".to_string());
        let Some(path) = crate::dialog::save_3mf(&format!("{}.3mf", stem)) else {
            return;
        };
        let (width_mm, height_mm) = self.print_size();
        let options = crate::stl::Options {
            width_mm,
            height_mm,
            thickness_mm: self.stl_thickness,
            step_mm: crate::stl::DEFAULT_STEP_MM,
            back: self.stl_back,
        };
        // A picture with a removed background prints as its own outline.
        let base = self.print_base(ed, w, h);
        let outcome = crate::stl::build_coloured_with_base(
            &self.layers,
            base.as_deref(),
            w,
            h,
            &options,
        )
        .and_then(
            |(tris, colours, report)| {
                let parts = crate::threemf::parts_from(&tris, &colours);
                crate::threemf::write(&path, &parts, &stem)
                    .map(|_| (report, parts.len()))
                    .map_err(|e| format!("Cannot write {}: {}", path.display(), e))
            },
        );
        match outcome {
            Ok((report, parts)) => {
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                self.note(format!(
                    "{} \u{00b7} {:.1} x {:.1} x {:.2} mm \u{00b7} {} parts",
                    name,
                    report.width_mm,
                    report.height_mm,
                    report.total_mm(),
                    parts
                ));
                self.toast = Some((path.clone(), std::time::Instant::now()));
            }
            Err(message) => self.fail(message),
        }
    }

    /// The settings and the picture the printed model is built from, as one
    /// number: the preview rebuilds only when it changes.
    pub(super) fn preview_mesh_key(&self) -> u64 {
        use std::hash::Hash;
        use std::hash::Hasher;
        #[inline]
        fn hash_f64(v: f64, h: &mut impl Hasher) {
            // The bits, not the value: -0.0 and 0.0 are the same point, but a
            // changed coordinate must always give another fingerprint.
            v.to_bits().hash(h);
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.stl_thickness.to_bits().hash(&mut h);
        self.stl_width.to_bits().hash(&mut h);
        self.stl_height.to_bits().hash(&mut h);
        self.stl_keep.hash(&mut h);
        let (w, hh) = self.print_size();
        w.to_bits().hash(&mut h);
        hh.to_bits().hash(&mut h);
        (self.stl_back as u8).hash(&mut h);
        self.layers.len().hash(&mut h);
        for layer in self.layers.iter() {
            // The colour of a ring is part of the model, and so is every point:
            // a picture can keep the same number of areas and still move one
            // point, and the preview must not show the old shape then.
            layer.color.r.hash(&mut h);
            layer.color.g.hash(&mut h);
            layer.color.b.hash(&mut h);
            layer.color.a.hash(&mut h);
            layer.shades.len().hash(&mut h);
            layer.rings.len().hash(&mut h);
            for ring in &layer.rings {
                match ring {
                    crate::svg::Ring::Polygon(points) => {
                        0u8.hash(&mut h);
                        points.len().hash(&mut h);
                        for (x, y) in points {
                            hash_f64(*x, &mut h);
                            hash_f64(*y, &mut h);
                        }
                    }
                    crate::svg::Ring::Cubic(curves) => {
                        1u8.hash(&mut h);
                        curves.len().hash(&mut h);
                        for curve in curves {
                            for point in curve {
                                hash_f64(point.x, &mut h);
                                hash_f64(point.y, &mut h);
                            }
                        }
                    }
                }
            }
        }
        h.finish()
    }

    /// Open the preview with the model the panel describes right now.
    pub(super) fn open_preview(&mut self) {
        self.finish_drawing();
        self.preview = Some(Preview {
            view: crate::view3d::View::default(),
            tris: Vec::new(),
            colours: Vec::new(),
            report: crate::stl::Report::default(),
            error: None,
            mesh_key: 0,
            image_key: 0,
            tex: None,
            dragging: false,
            check: crate::meshcheck::Check::default(),
        });
        self.rebuild_preview();
    }

    /// Build the mesh the preview shows. The layers are already in the window,
    /// so this is the same work as the export, without writing a file.
    pub(super) fn rebuild_preview(&mut self) {
        let Some(ed) = &self.editor else { return };
        let (w, h) = (ed.width, ed.height);
        let (width_mm, height_mm) = self.print_size();
        let options = crate::stl::Options {
            width_mm,
            height_mm,
            thickness_mm: self.stl_thickness,
            step_mm: crate::stl::DEFAULT_STEP_MM,
            back: self.stl_back,
        };
        let key = self.preview_mesh_key();
        let base = self.print_base(ed, w, h);
        let built = crate::stl::build_coloured_with_base(
            &self.layers,
            base.as_deref(),
            w,
            h,
            &options,
        );
        let Some(p) = self.preview.as_mut() else { return };
        p.mesh_key = key;
        p.image_key = 0;
        match built {
            Ok((tris, colours, report)) => {
                // The check runs with the build: it is cheap, and a user who
                // opens the preview should not have to ask for the facts.
                p.check = crate::meshcheck::check(&tris);
                p.tris = tris;
                p.colours = colours;
                p.report = report;
                p.error = None;
            }
            Err(message) => {
                p.tris.clear();
                p.colours.clear();
                p.check = crate::meshcheck::Check::default();
                p.error = Some(message);
            }
        }
    }

    /// The printed size in millimetres. While "keep proportions" is on, the
    /// height follows the picture; otherwise both numbers are the user's.
    pub(super) fn print_size(&self) -> (f64, f64) {
        if !self.stl_keep {
            return (self.stl_width, self.stl_height);
        }
        let (w, h) = match (&self.editor, &self.original) {
            (Some(ed), _) => (ed.width, ed.height),
            (None, Some(img)) => (img.width, img.height),
            (None, None) => return (self.stl_width, self.stl_height),
        };
        crate::stl::resolve_size(w, h, Some(self.stl_width), None)
    }

    /// Write the traced layers as an STL. The layers are already in the window,
    /// so this needs no second trace.
    pub(super) fn export_stl(&mut self) {
        self.finish_drawing();
        let Some(ed) = &self.editor else { return };
        let (w, h) = (ed.width, ed.height);
        let stem = self
            .input
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "png2svg".to_string());
        let Some(path) = crate::dialog::save_stl(&format!("{}.stl", stem)) else {
            return;
        };
        let (width_mm, height_mm) = self.print_size();
        let options = crate::stl::Options {
            width_mm,
            height_mm,
            thickness_mm: self.stl_thickness,
            step_mm: crate::stl::DEFAULT_STEP_MM,
            back: self.stl_back,
        };
        let base = self.print_base(ed, w, h);
        let outcome = crate::stl::build_coloured_with_base(
            &self.layers,
            base.as_deref(),
            w,
            h,
            &options,
        )
        .and_then(|(tris, _colours, report)| {
            crate::stl::write(&path, &tris)
                .map(|_| report)
                .map_err(|e| format!("Cannot write {}: {}", path.display(), e))
        });
        match outcome {
            Ok(report) => {
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                self.note(format!(
                    "{} \u{00b7} {:.1} x {:.1} x {:.2} mm \u{00b7} {} triangles",
                    name,
                    report.width_mm,
                    report.height_mm,
                    report.total_mm(),
                    report.triangles
                ));
                self.toast = Some((path.clone(), std::time::Instant::now()));
            }
            Err(message) => self.fail(message),
        }
    }

    /// The print in a 3D space: drag to turn it, scroll to zoom.
    pub(super) fn preview_window(&mut self, ctx: &egui::Context) {
        if self.preview.is_none() {
            return;
        }
        // The panel may have changed since the window opened.
        if self.preview.as_ref().map(|p| p.mesh_key) != Some(self.preview_mesh_key()) {
            self.rebuild_preview();
        }
        let Some(p) = self.preview.as_mut() else { return };
        let mut open = true;
        let mut reset = false;
        let screen = ctx.screen_rect();
        egui::Window::new("3D preview")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(720.0)
            .default_height(560.0)
            .min_width(360.0)
            .min_height(300.0)
            .default_pos(egui::pos2(
                (screen.width() - 740.0) / 2.0,
                (screen.height() - 600.0) / 2.0,
            ))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(e) = &p.error {
                        ui.label(egui::RichText::new(e).size(11.5).color(WARN));
                    } else {
                        ui.label(
                            egui::RichText::new("drag to turn \u{00b7} scroll to zoom")
                                .size(11.0)
                                .color(DIM),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if quiet_button(ui, "Reset view", 0.0).clicked() {
                            reset = true;
                        }
                        if !p.tris.is_empty() {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{:.1} \u{00d7} {:.1} \u{00d7} {:.2} mm \u{00b7} {} triangles",
                                    p.report.width_mm,
                                    p.report.height_mm,
                                    p.report.total_mm(),
                                    p.tris.len()
                                ))
                                .size(11.0)
                                .color(DIM),
                            );
                        }
                    });
                });
                if p.error.is_some() {
                    return;
                }
                ui.add_space(4.0);
                // An auto-sizing window reports no limit on its first frame, so
                // the picture gets a sensible size instead of a huge one. The
                // room for the two lines of the check is kept free here.
                let room = ui.available_size();
                let tucked = if p.report.thin > 0 { 46.0 } else { 26.0 };
                let size = egui::vec2(
                    if room.x.is_finite() {
                        room.x.clamp(240.0, 1600.0)
                    } else {
                        700.0
                    },
                    if room.y.is_finite() {
                        (room.y - tucked).clamp(160.0, 1200.0)
                    } else {
                        420.0
                    },
                );
                let (rect, response) =
                    ui.allocate_exact_size(size, egui::Sense::click_and_drag());
                if response.dragged() {
                    let d = response.drag_delta();
                    p.view.orbit(d.x, d.y);
                    p.dragging = true;
                    p.image_key = 0;
                }
                if response.drag_stopped() {
                    // The hand is still: draw the sharp picture once.
                    p.dragging = false;
                    p.image_key = 0;
                }
                if response.hovered() {
                    let scroll = ui.input(|i| i.raw_scroll_delta.y);
                    if scroll != 0.0 {
                        p.view.wheel(scroll);
                        p.image_key = 0;
                    }
                    ui.ctx().set_cursor_icon(if response.dragged() {
                        egui::CursorIcon::Grabbing
                    } else {
                        egui::CursorIcon::Grab
                    });
                }
                // A drag draws a quarter of the pixels and no extra samples,
                // which keeps a heavy model under the hand quick. The picture
                // after it is sharp again.
                // Pixels of the screen, not points, or a sharp screen gets a
                // soft picture.
                let share = if p.dragging { 0.5 } else { ui.ctx().pixels_per_point() };
                let px = [
                    ((rect.width() * share) as usize).clamp(80, 2400),
                    ((rect.height() * share) as usize).clamp(80, 1800),
                ];
                let samples = if p.dragging || p.tris.len() > 6000 {
                    1
                } else {
                    2
                };
                let key = view_key(&p.view, px, p.tris.len(), samples);
                if p.tex.is_none() || p.image_key != key {
                    let frame = crate::view3d::render(
                        &p.tris, &p.colours, &p.view, px[0], px[1], samples,
                    );
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [frame.width, frame.height],
                        &frame.rgba,
                    );
                    p.tex = Some(ui.ctx().load_texture(
                        "view3d",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                    p.image_key = key;
                }
                if let Some(tex) = &p.tex {
                    ui.painter().image(
                        tex.id(),
                        rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
                // What the check found: is it closed, how much material, how
                // big, and which areas are too narrow for a nozzle.
                ui.add_space(4.0);
                let solid = if p.check.watertight() {
                    egui::Color32::from_rgb(126, 200, 140)
                } else {
                    WARN
                };
                ui.label(egui::RichText::new(p.check.summary()).size(11.0).color(solid));
                if p.report.thin > 0 {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} area(s) narrower than {:.2} mm (thinnest {:.2} mm) - a {:.1} mm nozzle cannot lay them down on their own",
                            p.report.thin,
                            crate::stl::NOZZLE_MM,
                            p.report.thinnest_mm,
                            crate::stl::NOZZLE_MM
                        ))
                        .size(11.0)
                        .color(DIM),
                    );
                }
            });
        if reset {
            if let Some(p) = self.preview.as_mut() {
                p.view.reset();
                p.image_key = 0;
            }
        }
        if !open {
            self.preview = None;
        }
    }
}

/// The camera, the image size and the model, as one number: the preview draws
/// a new picture only when it changes.
pub(super) fn view_key(view: &crate::view3d::View, px: [usize; 2], tris: usize, samples: usize) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    view.yaw.to_bits().hash(&mut h);
    view.pitch.to_bits().hash(&mut h);
    view.zoom.to_bits().hash(&mut h);
    px.hash(&mut h);
    tris.hash(&mut h);
    samples.hash(&mut h);
    h.finish()
}
