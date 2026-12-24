//! The 3D print: the solid, its preview and the files.

use super::*;

/// A solid: its triangles, a colour for each, and what there is to say.
pub(super) type Solid = (Vec<crate::stl::Triangle>, Vec<[u8; 3]>, crate::stl::Report);
pub(super) type Built3d = Result<(Solid, crate::meshcheck::Check), String>;

/// What a model is built from. Holding on to the layers is what makes comparing
/// their address enough: nobody can write into them while this is here.
#[derive(Clone)]
pub(super) struct Print {
    layers: Arc<Vec<crate::svg::Layer>>,
    options: crate::stl::Options,
}

impl Print {
    pub(super) fn same(&self, other: &Print) -> bool {
        Arc::ptr_eq(&self.layers, &other.layers) && self.options == other.options
    }
}

impl EditorApp {
    fn print(&self) -> Print {
        let (width_mm, height_mm) = self.print_size();
        let options = crate::stl::Options {
            width_mm,
            height_mm,
            thickness_mm: self.stl_thickness,
            step_mm: crate::stl::DEFAULT_STEP_MM,
            back: self.stl_back,
        };
        Print { layers: self.layers.clone(), options }
    }

    /// The work of building the solid, for a worker thread. A picture with a
    /// removed background prints as its own outline, like on the command line.
    fn solid(&self) -> Option<impl FnOnce() -> Result<Solid, String> + Send + 'static> {
        let ed = self.editor.as_ref()?;
        let (w, h) = (ed.width, ed.height);
        let bare = ed.labels.iter().any(|&l| l < 0);
        let map = bare.then(|| (ed.labels.clone(), ed.palette.clone(), self.source.clone(), self.trace_cfg.clone()));
        let print = self.print();
        Some(move || {
            let base = map.map(|(labels, palette, source, cfg)| {
                let rings = crate::pipeline::silhouette(&labels, &palette, w, h, source.as_deref(), &cfg);
                crate::stl::silhouette_rings(&rings)
            });
            crate::stl::build_coloured_with_base(&print.layers, base.as_deref(), w, h, &print.options)
        })
    }

    /// Write the print as a 3MF, one part per colour, so the slicer knows which
    /// colour goes where without any painting, or as an STL of one object.
    pub(super) fn export_solid(&mut self, colours: bool) {
        self.finish_drawing();
        let Some(solid) = self.solid() else { return };
        let stem = self.input.as_ref().and_then(|p| p.file_stem());
        let stem = stem.map_or("png2svg".to_string(), |s| s.to_string_lossy().into_owned());
        let path = if colours {
            crate::dialog::save_3mf(&format!("{stem}.3mf"))
        } else {
            crate::dialog::save_stl(&format!("{stem}.stl"))
        };
        let Some(path) = path else { return };
        self.write_with(path, move || {
            let (tris, paint, report) = solid()?;
            let (bytes, count) = if colours {
                let parts = crate::threemf::parts_from(&tris, &paint);
                (crate::threemf::encode(&parts, &stem), format!("{} parts", parts.len()))
            } else {
                (crate::stl::encode(&tris), format!("{} triangles", tris.len()))
            };
            let size = format!("{:.1} x {:.1} x {:.2} mm", report.width_mm, report.height_mm, report.total_mm());
            Ok((bytes, format!("{size} \u{00b7} {count}")))
        });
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
            print: self.print(),
            building: None,
            image_key: 0,
            tex: None,
            dragging: false,
            check: crate::meshcheck::Check::default(),
        });
        self.rebuild_preview();
        self.collect_preview(std::time::Duration::from_millis(if cfg!(test) { 60_000 } else { 60 }));
    }

    /// Build the mesh the preview shows. The layers are already in the window,
    /// so this is the same work as the export, without writing a file.
    fn rebuild_preview(&mut self) {
        let Some(solid) = self.solid() else { return };
        let print = self.print();
        let Some(p) = self.preview.as_mut() else { return };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // The check runs with the build: it is cheap, and a user who opens
            // the preview should not have to ask for the facts.
            let _ = tx.send(solid().map(|s| {
                let check = crate::meshcheck::check(&s.0);
                (s, check)
            }));
        });
        p.print = print;
        p.building = Some(rx);
    }

    fn collect_preview(&mut self, wait: std::time::Duration) {
        use std::sync::mpsc::RecvTimeoutError;
        let Some(p) = self.preview.as_mut() else { return };
        let Some(rx) = &p.building else { return };
        let built = match rx.recv_timeout(wait) {
            Err(RecvTimeoutError::Timeout) => return,
            Err(RecvTimeoutError::Disconnected) => Err("The model could not be built.".to_string()),
            Ok(built) => built,
        };
        p.building = None;
        p.image_key = 0;
        p.error = None;
        match built {
            Ok((solid, check)) => {
                (p.tris, p.colours, p.report) = solid;
                p.check = check;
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

    /// The print in a 3D space: drag to turn it, scroll to zoom.
    pub(super) fn preview_window(&mut self, ctx: &egui::Context) {
        let Some(p) = &self.preview else { return };
        // The panel may have changed since the window opened.
        if p.building.is_none() && !p.print.same(&self.print()) {
            self.rebuild_preview();
        }
        self.collect_preview(std::time::Duration::from_millis(if cfg!(test) { 60_000 } else { 0 }));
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
                if p.building.is_some() {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(60));
                }
                if p.error.is_some() {
                    return;
                }
                if p.tris.is_empty() {
                    ui.centered_and_justified(|ui| ui.spinner());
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
