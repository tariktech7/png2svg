//! Looking for a new version and installing it.

use super::*;

impl EditorApp {
    /// Ask GitHub for a newer release in the background, so the window never
    /// waits for the network.
    pub(super) fn check_for_update(&mut self, ctx: &egui::Context) {
        if self.update_rx.is_some()
            || std::env::var_os("PNG2SVG_NO_UPDATE").is_some()
            || crate::update::store_managed()
        {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let found = crate::update::check();
            let _ = tx.send(UpdateEvent::Checked(found));
            ctx.request_repaint();
        });
    }

    /// The Help-menu entry. It answers in the status line, because the banner
    /// stays away when there is nothing newer.
    pub(super) fn check_for_update_now(&mut self, ctx: &egui::Context) {
        if let Some(release) = self.update.release.clone() {
            self.update.hidden = false;
            self.note(format!(
                "Version {} is available. The box in the corner installs it.",
                release.version
            ));
            return;
        }
        if self.update_rx.is_some() {
            self.note("Already asking GitHub for a newer version.");
            return;
        }
        if crate::update::store_managed() {
            self.note(format!(
                "This is version {}. The Microsoft Store keeps it up to date.",
                crate::cli::VERSION
            ));
            return;
        }
        if std::env::var_os("PNG2SVG_NO_UPDATE").is_some() {
            self.note(format!(
                "Update checks are off (PNG2SVG_NO_UPDATE). This is version {}.",
                crate::cli::VERSION
            ));
            return;
        }
        self.update.asked = true;
        self.note("Asking GitHub for a newer version\u{2026}");
        self.check_for_update(ctx);
    }

    pub(super) fn poll_update(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        let mut finished = false;
        if let Some(rx) = &self.update_rx {
            loop {
                match rx.try_recv() {
                    Ok(event) => events.push(event),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
        } else {
            return;
        }
        // Dropping the finished channel is what lets the Help menu ask again
        // later in the same run.
        if finished {
            self.update_rx = None;
        }
        let mut any = false;
        for event in events {
            any = true;
            match event {
                UpdateEvent::Checked(Some(release)) => {
                    let asked = self.update.asked;
                    self.update.asked = false;
                    self.update.hidden = false;
                    self.update.release = Some(release.clone());
                    if asked {
                        self.note(format!("Version {} is available.", release.version));
                    }
                }
                UpdateEvent::Checked(None) => {
                    if self.update.asked {
                        self.update.asked = false;
                        self.note(format!(
                            "You have the newest version ({}).",
                            crate::cli::VERSION
                        ));
                    }
                }
                UpdateEvent::Downloaded(result) => {
                    match result.and_then(|bytes| self.restart_for_update(ctx, &bytes)) {
                        Ok(()) => std::process::exit(0),
                        Err(message) => {
                            self.update.busy = false;
                            self.update.error = Some(message);
                        }
                    }
                }
            }
        }
        if any {
            ctx.request_repaint();
        }
    }

    fn restart_for_update(&mut self, ctx: &egui::Context, bytes: &[u8]) -> Result<(), String> {
        if self.batch.as_ref().is_some_and(BatchUi::running) {
            return Err("Finish the batch before installing the update.".into());
        }
        if self.loading.is_some() {
            return Err("Wait for the picture to finish loading before installing the update.".into());
        }
        if let Some(editor) = &self.editor {
            let clipboard_only = self.input.is_none() && self.project_path.is_none();
            if editor.version() != self.kept_version || clipboard_only {
                let project = self.collect_project().ok_or("Cannot read the current session.")?;
                crate::project::save_autosave(&project)
                    .map_err(|e| format!("Cannot save your session before restarting: {e}"))?;
                self.saved_version = editor.version();
            }
        }
        self.save_window(ctx);
        let current = std::env::current_exe().map_err(|e| format!("Cannot find this program: {e}"))?;
        let reopen = self.project_path.as_deref().or(self.input.as_deref());
        crate::update::install_and_restart(bytes, &current, reopen)
    }

    /// Download in the background. The UI saves the latest state before it
    /// hands off to the downloaded copy.
    pub(super) fn install_update(&mut self, ctx: &egui::Context) {
        let Some(release) = self.update.release.clone() else {
            return;
        };
        if self.update.busy {
            return;
        }
        self.update.busy = true;
        self.update.error = None;
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(UpdateEvent::Downloaded(crate::update::download(&release)));
            ctx.request_repaint();
        });
    }

    /// The notification in the top-left corner of the window.
    pub(super) fn update_banner(&mut self, ctx: &egui::Context) {
        if self.update.release.is_none() || self.update.hidden {
            return;
        }
        let version = self
            .update
            .release
            .as_ref()
            .map(|r| r.version.clone())
            .unwrap_or_default();
        let busy = self.update.busy;
        let error = self.update.error.clone();

        let mut install = false;
        let mut later = false;
        egui::Area::new(egui::Id::new("update-banner"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(72.0, 64.0))
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(CARD)
                    .stroke(egui::Stroke::new(1.0f32, ACCENT))
                    .rounding(10.0f32)
                    .inner_margin(egui::Margin::symmetric(14.0, 12.0))
                    .show(ui, |ui| {
                        ui.set_max_width(340.0);
                        ui.label(
                            egui::RichText::new("Update available")
                                .size(14.0)
                                .strong()
                                .color(TEXT),
                        );
                        ui.add_space(4.0);
                        if let Some(message) = &error {
                            ui.label(egui::RichText::new(message).size(11.5).color(DANGER));
                        } else if busy {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    egui::RichText::new("Installing the new version…")
                                        .size(11.5)
                                        .color(DIM),
                                );
                            });
                            return;
                        } else {
                            ui.label(
                                egui::RichText::new(format!(
                                    "png2svg {} is ready. The window will restart after the download.",
                                    version
                                ))
                                .size(11.5)
                                .color(DIM),
                            );
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let label = if error.is_some() {
                                "Try again"
                            } else {
                                "Install now"
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(label).strong().color(egui::Color32::WHITE),
                                    )
                                    .fill(ACCENT)
                                    .rounding(6.0),
                                )
                                .clicked()
                            {
                                install = true;
                            }
                            if ui.button("Later").clicked() {
                                later = true;
                            }
                        });
                    });
            });

        if install {
            self.install_update(ctx);
        }
        if later {
            self.update.hidden = true;
        }
    }
}
