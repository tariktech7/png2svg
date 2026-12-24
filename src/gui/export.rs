//! Getting the result out: files in every format, and the clipboard.

use super::*;
use crate::export::Format;

impl EditorApp {
    /// The settings a file is written with: those of the trace, and what the
    /// window says about the file.
    pub(super) fn export_cfg(&self) -> Config {
        Config {
            format: self.cfg.format,
            png_size: self.cfg.png_size,
            width_mm: self.cfg.width_mm,
            height_mm: None,
            ..self.trace_cfg.clone()
        }
    }

    pub(super) fn format_name(&self) -> String {
        self.cfg.format.extension().to_uppercase()
    }

    /// Where the file goes when nobody is asked: next to the picture.
    fn export_path(&self) -> Option<PathBuf> {
        let cfg = Config { output: None, out_dir: None, ..self.cfg.clone() };
        self.input.as_ref().map(|p| crate::files::output_for(p, &cfg))
    }

    /// Choose a place. The ending of the name picks the format.
    pub(super) fn export(&mut self) {
        if self.editor.is_none() {
            self.fail("Open an image first.".to_string());
            return;
        }
        let name = self.export_path().unwrap_or_else(|| PathBuf::from("picture").with_extension(self.cfg.format.extension()));
        let name = name.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if let Some(path) = crate::dialog::save_as(&name, self.cfg.format) {
            if let Some(format) = Format::of_path(&path).filter(|f| !f.is_solid()) {
                self.cfg.format = format;
            }
            self.write_file(path);
        }
    }

    /// One press: the file next to its picture. A pasted picture has no place
    /// of its own, so that one asks.
    pub(super) fn quick_export(&mut self) {
        if self.editor.is_none() {
            self.fail("Open an image first.".to_string());
            return;
        }
        let Some(path) = self.export_path() else {
            self.export();
            return;
        };
        // A file this session did not write may be somebody's work.
        if path.exists()
            && !self.written.contains(&path)
            && !crate::dialog::confirm(
                "png2svg",
                &format!(
                    "{} exists already.\n\nReplace it?",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ),
            )
        {
            self.note("Nothing written. Ctrl+E picks another place.");
            return;
        }
        self.write_file(path);
    }

    fn write_file(&mut self, path: PathBuf) {
        self.finish_drawing();
        let (art, cfg) = (self.art.clone(), self.export_cfg());
        let svg = (cfg.format == Format::Svg).then(|| self.svg.clone());
        let title = self.document_name();
        self.write_with(path, move || {
            let bytes = match svg {
                Some(svg) => svg.into_bytes(),
                None => crate::export::write(&art, cfg.format, &cfg, &title),
            };
            let size = panel::size_text(bytes.len());
            Ok((bytes, size))
        });
    }

    /// Make a file and write it on a worker thread: a poster takes seconds.
    /// The work returns the bytes and what there is to say about them.
    pub(super) fn write_with(
        &mut self,
        path: PathBuf,
        work: impl FnOnce() -> Result<(Vec<u8>, String), String> + Send + 'static,
    ) {
        self.finish_writing();
        let (tx, rx) = std::sync::mpsc::channel();
        self.note(format!("Writing {}\u{2026}", path.file_name().unwrap_or_default().to_string_lossy()));
        std::thread::spawn(move || {
            let done = work().and_then(|(bytes, note)| {
                std::fs::write(&path, bytes).map_err(|e| format!("Cannot write {}: {}", path.display(), e))?;
                Ok((path, note))
            });
            let _ = tx.send(done);
        });
        self.writing = Some(rx);
        // A small file is there before the next frame.
        let wait = if cfg!(test) { 60_000 } else { 40 };
        self.collect_writing(std::time::Duration::from_millis(wait));
    }

    /// Nothing may end while a file is half written.
    pub(super) fn finish_writing(&mut self) {
        while self.writing.is_some() {
            self.collect_writing(std::time::Duration::from_millis(200));
        }
    }

    pub(super) fn poll_writing(&mut self, ctx: &egui::Context) {
        if self.writing.is_some() {
            self.collect_writing(std::time::Duration::ZERO);
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
        }
    }

    fn collect_writing(&mut self, wait: std::time::Duration) {
        use std::sync::mpsc::RecvTimeoutError;
        let Some(rx) = &self.writing else { return };
        match rx.recv_timeout(wait) {
            Ok(Ok((path, note))) => {
                self.note(format!("Wrote {} \u{00b7} {note}", path.display()));
                if !self.written.contains(&path) {
                    self.written.push(path.clone());
                }
                self.toast = Some((path, std::time::Instant::now()));
            }
            Ok(Err(e)) => self.fail(e),
            Err(RecvTimeoutError::Timeout) => return,
            Err(RecvTimeoutError::Disconnected) => self.fail("The file could not be written.".to_string()),
        }
        self.writing = None;
    }

    /// As a vector for programs that take one, and as text for the others.
    pub(super) fn copy_svg(&mut self, ctx: &egui::Context) {
        self.finish_drawing();
        if self.editor.is_none() {
            self.fail("Open an image first.".to_string());
            return;
        }
        if !crate::clipboard::write_svg(&self.svg) {
            ctx.copy_text(self.svg.clone());
        }
        self.note(format!("The SVG is on the clipboard ({}).", panel::size_text(self.svg.len())));
    }

    /// As pixels, with transparency, in the size a PNG would have.
    pub(super) fn copy_picture(&mut self) {
        self.finish_drawing();
        if self.editor.is_none() {
            self.fail("Open an image first.".to_string());
            return;
        }
        let cfg = Config { format: Format::Png, ..self.export_cfg() };
        let art = self.art.printed();
        // More than a clipboard should carry.
        let long = art.frame.width.max(art.frame.height).max(1) as f64;
        let view = art.view(crate::export::png_scale(&art, &cfg).min(8000.0 / long));
        let rgba = crate::preview::draw_art(&art, &view);
        if crate::clipboard::write_picture(view.width, view.height, &rgba) {
            self.note(format!("The picture is on the clipboard ({} x {}).", view.width, view.height));
        } else {
            self.fail("The clipboard is busy. Try again.".to_string());
        }
    }
}
