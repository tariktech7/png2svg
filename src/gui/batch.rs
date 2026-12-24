//! Converting many pictures: the window and its worker.

use super::*;

impl EditorApp {
    /// The settings a run uses: what the sliders show, with the trace factor
    /// and the blur, and the same blur floor `rebuild_from` applies.
    pub(super) fn current_cfg(&self) -> Config {
        let mut cfg = self.cfg.clone();
        cfg.upscale = self.upscale;
        cfg.denoise = self.denoise;
        if cfg.upscale >= 2 {
            let floor = 0.4 * cfg.upscale as f64;
            if cfg.denoise < floor {
                cfg.denoise = floor;
            }
        }
        // With Auto on, every picture of the run gets its own settings.
        cfg.auto = self.auto_active();
        cfg
    }

    /// Pick the pictures and show the run window for them. Nothing is converted
    /// until the user presses Start.
    pub(super) fn pick_batch_files(&mut self) {
        if self.show_running_batch() {
            return;
        }
        let picked = crate::dialog::open_images();
        if !picked.is_empty() {
            self.open_batch(&picked);
        }
    }

    pub(super) fn open_batch(&mut self, picked: &[PathBuf]) {
        if self.show_running_batch() {
            return;
        }
        let jobs = crate::batch::jobs_for(picked, &self.current_cfg());
        if jobs.is_empty() {
            self.fail("There is no picture in that.".to_string());
            return;
        }
        // One folder name when every picture comes from the same place, so the
        // first line of the window says something useful.
        let parent = jobs[0].input.parent().map(|p| p.to_path_buf());
        let folder = match &parent {
            Some(p) if jobs.iter().all(|j| j.input.parent() == Some(p.as_path())) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string()),
            _ => "several folders".to_string(),
        };
        let n = jobs.len();
        self.batch = Some(BatchUi {
            folder,
            jobs,
            // Past the end: nothing runs before Start is pressed.
            next: n,
            results: Vec::new(),
            skipped: 0,
            overwrite: false,
            cfg: self.current_cfg(),
            visible: true,
            started: std::time::Instant::now(),
            rx: None,
            finished: true,
        });
        self.note(format!(
            "{} picture(s) picked. Press Start in the Batch window.",
            n
        ));
    }

    fn show_running_batch(&mut self) -> bool {
        if let Some(batch) = self.batch.as_mut().filter(|batch| batch.running()) {
            batch.visible = true;
            return true;
        }
        false
    }

    /// Keep the open batch going: one picture at a time, on a worker thread, so
    /// the window answers while a big photo is traced.
    pub(super) fn batch_tick(&mut self, ctx: &egui::Context) {
        let mut just_finished = false;
        if let Some(b) = self.batch.as_mut() {
            if let Some(rx) = &b.rx {
                match rx.try_recv() {
                    Ok(Some(done)) => b.results.push(done),
                    Ok(None) => b.skipped += 1,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        ctx.request_repaint_after(std::time::Duration::from_millis(40));
                        return;
                    }
                    Err(_) => {
                        let job = &b.jobs[b.next - 1];
                        b.results.push(crate::batch::Done {
                            input: job.input.clone(),
                            output: job.output.clone(),
                            error: Some("The trace stopped unexpectedly.".to_string()),
                            ms: 0,
                            bytes: 0,
                        });
                    }
                }
                b.rx = None;
            }
            if b.next < b.jobs.len() {
                let job = b.jobs[b.next].clone();
                b.next += 1;
                if !b.overwrite && job.output.exists() {
                    // Never overwrite a file the user did not agree to lose.
                    b.skipped += 1;
                } else {
                    let cfg = b.cfg.clone();
                    let overwrite = b.overwrite;
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(crate::batch::run_one(&job, &cfg, overwrite));
                    });
                    b.rx = Some(rx);
                }
                ctx.request_repaint();
            } else if !b.finished {
                b.finished = true;
                just_finished = true;
            }
        }
        if just_finished {
            if let Some(b) = self.batch.as_ref() {
                let written = b.results.iter().filter(|r| r.ok()).count();
                let failed = b.results.len() - written;
                let text = format!(
                    "Batch finished: {} written, {} failed, {} skipped \u{00b7} {} ms.",
                    written,
                    failed,
                    b.skipped,
                    b.started.elapsed().as_millis()
                );
                if failed > 0 {
                    self.fail(text);
                } else {
                    self.note(text);
                }
            }
        }
    }

    pub(super) fn batch_window(&mut self, ctx: &egui::Context) {
        let Some(b) = self.batch.as_ref().filter(|batch| batch.visible) else { return };
        let mut open = true;
        let mut start = false;
        let mut overwrite = b.overwrite;
        let total = b.jobs.len();
        let done = b.results.len() + b.skipped;
        let running = b.running();
        let auto = if running { b.cfg.auto } else { self.auto_active() };
        let mut show = None;
        let mut format = None;
        let folder = b.folder.clone();
        let screen = ctx.screen_rect();
        egui::Window::new("Batch")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(480.0)
            .default_pos(egui::pos2(
                (screen.width() - 540.0) / 2.0,
                (screen.height() - 420.0) / 2.0,
            ))
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(folder.clone()).size(12.0).color(TEXT),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "{} picture(s) \u{00b7} each {} is written next to its picture \u{00b7} {}",
                        total,
                        b.cfg.format.extension().to_uppercase(),
                        if auto {
                            "Auto picks the settings per picture"
                        } else {
                            "with the settings of the window"
                        }
                    ))
                    .size(11.0)
                    .color(DIM),
                );
                ui.add_space(8.0);
                ui.add_enabled_ui(!running, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                    format = panel::format_tiles(ui, b.cfg.format);
                    ui.checkbox(&mut overwrite, "Replace files that already exist")
                        .on_hover_text("Off: a picture that has its file already is skipped, so nothing is lost by accident");
                });
                ui.add_space(6.0);
                let share = if total == 0 {
                    0.0
                } else {
                    done as f32 / total as f32
                };
                ui.add(
                    egui::ProgressBar::new(share)
                        .desired_width(ui.available_width())
                        .fill(ACCENT)
                        .text(format!("{} / {}", done, total)),
                );
                ui.horizontal(|ui| {
                    let ready = !running && total > 0;
                    let button = ui.add_enabled_ui(ready, |ui| strong_button(ui, "Start", 90.0)).inner;
                    start = ready && button.on_hover_text("Convert every picture of the list").clicked();
                    if running {
                        let name = b
                            .jobs
                            .get(b.next.saturating_sub(1))
                            .and_then(|j| j.input.file_name())
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        ui.label(egui::RichText::new(name).size(11.0).color(DIM));
                    } else if let Some(r) = b.results.iter().find(|r| r.ok()) {
                        if quiet_button(ui, "Show in folder", 0.0).clicked() {
                            show = Some(r.output.clone());
                        }
                    }
                });
                if !b.results.is_empty() {
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            // Newest first: the file that just finished is the
                            // one the user is looking for.
                            for r in b.results.iter().rev() {
                                let name = r
                                    .input
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                let written = r.output.display().to_string();
                                match &r.error {
                                    None => {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} \u{00b7} {} ms \u{00b7} {} B",
                                                name, r.ms, r.bytes
                                            ))
                                            .size(11.0)
                                            .color(DIM),
                                        )
                                        .on_hover_text(written);
                                    }
                                    Some(e) => {
                                        ui.label(
                                            egui::RichText::new(format!("{} \u{00b7} {}", name, e))
                                                .size(11.0)
                                                .color(DANGER),
                                        )
                                        .on_hover_text(written);
                                    }
                                }
                            }
                        });
                }
            });
        if let Some(path) = show {
            crate::dialog::reveal(&path);
        }
        if let Some(format) = format {
            // Another format, other file names.
            self.cfg.format = format;
            let cfg = self.current_cfg();
            if let Some(b) = self.batch.as_mut() {
                let inputs: Vec<PathBuf> = b.jobs.iter().map(|job| job.input.clone()).collect();
                b.jobs = crate::batch::jobs_for(&inputs, &cfg);
                b.next = b.jobs.len();
                b.results.clear();
                b.skipped = 0;
                b.cfg = cfg;
            }
        }
        if let Some(b) = self.batch.as_mut() {
            b.overwrite = overwrite;
        }
        if start {
            let cfg = self.current_cfg();
            if let Some(b) = self.batch.as_mut() {
                if overwrite {
                    let input_cfg = Config {
                        inputs: b.jobs.iter().map(|job| job.input.clone()).collect(),
                        ..Config::default()
                    };
                    let work: Vec<_> = b.jobs.iter()
                        .map(|job| (job.input.clone(), job.output.clone()))
                        .collect();
                    if let Err(message) = crate::files::validate_outputs(&input_cfg, &work) {
                        self.fail(message);
                        return;
                    }
                }
                b.cfg = cfg;
                b.next = 0;
                b.results.clear();
                b.skipped = 0;
                b.started = std::time::Instant::now();
                b.finished = false;
            }
        }
        if !open {
            if let Some(b) = self.batch.as_mut().filter(|batch| batch.running()) {
                b.visible = false;
            } else {
                self.batch = None;
            }
        }
    }
}
