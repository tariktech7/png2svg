//! What the window remembers between runs: its size, where it sat on the
//! screen, whether it was maximised, and how wide the right-hand column is.
//!
//! The start window used to be maximised on every launch, wherever the user had
//! put it the time before. This keeps the last shape so the next start looks
//! like the one that was closed.

use std::path::{Path, PathBuf};

use crate::export::Format;

/// The smallest window the app runs in, in points.
pub const MIN_WIDTH: f32 = 800.0;
pub const MIN_HEIGHT: f32 = 560.0;
/// The size the first start opens with. Wide enough for the picture,
/// the tool rail and the side panel next to each other.
pub const START_WIDTH: f32 = 1280.0;
pub const START_HEIGHT: f32 = 840.0;
/// Nothing this big is a real window; a corrupt file must not open one.
const MAX_SIDE: f32 = 16000.0;
/// The right-hand column, in points. Narrower than this and the rows crowd;
/// wider than this and the picture loses too much room.
pub const MIN_PANEL_WIDTH: f32 = 250.0;
pub const MAX_PANEL_WIDTH: f32 = 560.0;
pub const START_PANEL_WIDTH: f32 = 304.0;

#[derive(Clone, Debug, PartialEq)]
pub struct WindowState {
    pub width: f32,
    pub height: f32,
    /// Top left corner on the screen. `None` on the first start, so the window
    /// manager picks a place.
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub maximized: bool,
    /// Width of the right-hand column, dragged by the user.
    pub panel_width: f32,
    /// The sections of that column the user folded away, by title.
    pub closed_sections: Vec<String>,
    /// The files opened last, newest first.
    pub recent: Vec<PathBuf>,
    /// The format the last export was written in.
    pub format: Format,
}

/// How many files the window remembers.
pub const MAX_RECENT: usize = 8;

impl Default for WindowState {
    fn default() -> Self {
        WindowState {
            width: START_WIDTH,
            height: START_HEIGHT,
            x: None,
            y: None,
            maximized: false,
            panel_width: START_PANEL_WIDTH,
            closed_sections: Vec::new(),
            recent: Vec::new(),
            format: Format::Svg,
        }
    }
}

impl WindowState {
    /// Read what `to_text` wrote. Anything unreadable falls back to the default,
    /// so a hand-edited or half-written file still opens a window.
    pub fn parse(text: &str) -> Self {
        let mut state = WindowState::default();
        let mut pos = None;
        for line in text.lines() {
            // Before the comments are cut off: a path may hold a '#'.
            if let Some(path) = line.strip_prefix("recent=") {
                if state.recent.len() < MAX_RECENT && !path.trim().is_empty() {
                    state.recent.push(PathBuf::from(path.trim()));
                }
                continue;
            }
            let line = line.split('#').next().unwrap_or("").trim();
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "size" => {
                    if let Some((w, h)) = value.split_once('x') {
                        if let (Ok(w), Ok(h)) = (w.trim().parse::<f32>(), h.trim().parse::<f32>()) {
                            if w > 0.0 && h > 0.0 {
                                state.width = w.clamp(MIN_WIDTH, MAX_SIDE);
                                state.height = h.clamp(MIN_HEIGHT, MAX_SIDE);
                            }
                        }
                    }
                }
                "pos" => {
                    if let Some((x, y)) = value.split_once(',') {
                        if let (Ok(x), Ok(y)) = (x.trim().parse::<f32>(), y.trim().parse::<f32>()) {
                            if x.is_finite() && y.is_finite() {
                                pos = Some((x, y));
                            }
                        }
                    }
                }
                "maximized" => {
                    state.maximized = matches!(value, "1" | "true" | "yes" | "on");
                }
                "panel" => {
                    if let Ok(w) = value.parse::<f32>() {
                        if w.is_finite() {
                            state.panel_width = w.clamp(MIN_PANEL_WIDTH, MAX_PANEL_WIDTH);
                        }
                    }
                }
                "format" => {
                    state.format = Format::from_name(value).filter(|f| !f.is_solid()).unwrap_or_default();
                }
                "closed" => {
                    state.closed_sections = value
                        .split(',')
                        .map(str::trim)
                        .filter(|name| {
                            !name.is_empty()
                                && name.len() <= 40
                                && name
                                    .chars()
                                    .all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '-')
                        })
                        .take(24)
                        .map(str::to_string)
                        .collect();
                }
                _ => {}
            }
        }
        state.x = pos.map(|p| p.0);
        state.y = pos.map(|p| p.1);
        state
    }

    pub fn to_text(&self) -> String {
        let mut text = String::new();
        text.push_str("# png2svg window - delete this file to start at the default size\n");
        text.push_str(&format!(
            "size={}x{}\n",
            self.width.round() as i64,
            self.height.round() as i64
        ));
        if let (Some(x), Some(y)) = (self.x, self.y) {
            text.push_str(&format!(
                "pos={},{}\n",
                x.round() as i64,
                y.round() as i64
            ));
        }
        text.push_str(&format!("maximized={}\n", if self.maximized { 1 } else { 0 }));
        text.push_str(&format!("format={}\n", self.format.extension()));
        text.push_str(&format!(
            "panel={}\n",
            self.panel_width.clamp(MIN_PANEL_WIDTH, MAX_PANEL_WIDTH).round() as i64
        ));
        if !self.closed_sections.is_empty() {
            text.push_str(&format!("closed={}\n", self.closed_sections.join(",")));
        }
        for path in self.recent.iter().take(MAX_RECENT) {
            text.push_str(&format!("recent={}\n", path.display()));
        }
        text
    }

    /// A window that is smaller than the minimum or off the screen is not worth
    /// restoring: keep the size, drop the place.
    pub fn sane_pos(&self) -> Option<(f32, f32)> {
        match (self.x, self.y) {
            (Some(x), Some(y))
                if x.is_finite()
                    && y.is_finite()
                    && x > -self.width.max(MIN_WIDTH)
                    && y > -self.height.max(MIN_HEIGHT)
                    && x < MAX_SIDE
                    && y < MAX_SIDE =>
            {
                Some((x, y))
            }
            _ => None,
        }
    }
}

pub fn path() -> PathBuf {
    crate::project::data_dir().join("window.txt")
}

pub fn load() -> WindowState {
    load_at(&path())
}

pub fn save(state: &WindowState) {
    let _ = save_at(&path(), state);
}

pub fn load_at(path: &Path) -> WindowState {
    match std::fs::read_to_string(path) {
        Ok(text) => WindowState::parse(&text),
        Err(_) => WindowState::default(),
    }
}

pub fn save_at(path: &Path, state: &WindowState) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, state.to_text())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A private directory under the OS temp dir that removes itself.
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "png2svg-window-{}-{}",
                std::process::id(),
                name
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_saved_window_comes_back_the_same() {
        let state = WindowState {
            width: 1100.0,
            height: 720.0,
            x: Some(-120.0),
            y: Some(40.0),
            maximized: true,
            panel_width: 402.0,
            closed_sections: vec!["Quality".to_string(), "3D print".to_string()],
            recent: vec![PathBuf::from("C:\\art #2\\logo.png"), PathBuf::from("b.jpg")],
            format: Format::Pdf,
        };
        assert_eq!(WindowState::parse(&state.to_text()), state);
    }

    #[test]
    fn the_folded_sections_come_back_and_stay_sane() {
        let state = WindowState {
            closed_sections: vec!["Output".to_string(), "Quality".to_string()],
            ..WindowState::default()
        };
        assert_eq!(
            WindowState::parse(&state.to_text()).closed_sections,
            state.closed_sections
        );
        // An older file without the key folds nothing away.
        assert!(WindowState::parse("size=1000x700\n")
            .closed_sections
            .is_empty());
        // Junk is dropped instead of opening a strange section later.
        let odd = WindowState::parse("closed=Quality, ,<script>,Output\n");
        assert_eq!(odd.closed_sections, vec!["Quality", "Output"]);
    }

    #[test]
    fn the_column_width_comes_back_and_stays_sane() {
        let state = WindowState {
            panel_width: 402.0,
            ..WindowState::default()
        };
        assert_eq!(WindowState::parse(&state.to_text()).panel_width, 402.0);
        // A hand-edited file cannot squeeze or blow up the column.
        assert_eq!(WindowState::parse("panel=10\n").panel_width, MIN_PANEL_WIDTH);
        assert_eq!(WindowState::parse("panel=9000\n").panel_width, MAX_PANEL_WIDTH);
        assert_eq!(WindowState::parse("panel=wide\n").panel_width, START_PANEL_WIDTH);
        assert_eq!(
            WindowState::parse("size=1000x700\n").panel_width,
            START_PANEL_WIDTH,
            "an older file without the key keeps the default"
        );
    }

    #[test]
    fn the_first_start_has_a_sane_window() {
        let state = WindowState::default();
        assert_eq!(state.width, START_WIDTH);
        assert_eq!(state.height, START_HEIGHT);
        assert!(!state.maximized, "a fresh start is a window, not the screen");
        assert_eq!(state.sane_pos(), None, "no place is remembered yet");
    }

    #[test]
    fn a_tiny_or_missing_file_falls_back_to_the_default() {
        assert_eq!(WindowState::parse(""), WindowState::default());
        assert_eq!(WindowState::parse("nonsense\n= = =\n"), WindowState::default());
        let small = WindowState::parse("size=10x10\n");
        assert_eq!(small.width, MIN_WIDTH, "below the minimum is lifted up");
        assert_eq!(small.height, MIN_HEIGHT);
    }

    #[test]
    fn a_window_far_off_the_screen_keeps_its_size_only() {
        let state = WindowState::parse("size=1000x700\npos=-90000,-90000\n");
        assert_eq!((state.width, state.height), (1000.0, 700.0));
        assert_eq!(state.sane_pos(), None, "the place is dropped");
        let ok = WindowState::parse("size=1000x700\npos=200,120\n");
        assert_eq!(ok.sane_pos(), Some((200.0, 120.0)));
    }

    #[test]
    fn a_saved_window_is_read_back_from_disk() {
        let dir = Scratch::new("roundtrip");
        let file = dir.0.join("deep").join("window.txt");
        let state = WindowState {
            width: 1440.0,
            height: 900.0,
            x: Some(32.0),
            y: Some(16.0),
            maximized: false,
            panel_width: 320.0,
            closed_sections: vec!["Palette".to_string()],
            recent: Vec::new(),
            format: Format::Svg,
        };
        save_at(&file, &state).unwrap();
        assert_eq!(load_at(&file), state);
        assert_eq!(load_at(&dir.0.join("missing.txt")), WindowState::default());
    }
}
