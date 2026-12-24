//! Project files: the working state of one picture, on disk.
//!
//! A session lives in memory only. One crash, one hard kill, or one evening
//! spent on a good result and closed by accident, and the merges are gone. This
//! file writes the label map, the palette and the settings into a single file,
//! so the window can save on purpose and keep a copy on its own while the user
//! works.
//!
//! The format is private and deliberately boring:
//!
//! ```text
//! "PSPJ"  u16 version
//! path    u32 length + UTF-8 bytes (0 = no file)
//! width   u32
//! height  u32
//! palette u16 count + 4 bytes each (r,g,b,a)
//! fixed   u16 count + 4 bytes each   (the palette forced from a file, if any)
//! labels  RLE: u32 pair count + (i32 value, u32 run) each
//! settings: fixed order, see `write_settings`
//! ```
//!
//! Everything is little-endian. The label map is run-length encoded because it
//! is almost always long runs of one value; a 1600x1600 picture with a dozen
//! colours shrinks from 10 MB to a few hundred kB, which is what makes an
//! autosave every few seconds acceptable.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::art::Make;
use crate::cli::{Config, FitMode};
use crate::editor::Origin;
use crate::export::Format;
use crate::image::Rgba;
use crate::preset::PresetKind;
use crate::quantize::Mode;

const MAGIC: &[u8; 4] = b"PSPJ";
/// 2 added the seam cover and the simplify tolerance to the settings block,
/// 3 added the gradient switch, 4 measures the curve error against the real
/// border, 5 keeps what the picture was before the edits, 6 adds what is made
/// of it and the format it is exported in. Older files still load, with the
/// values they do not have at their defaults.
const VERSION: u16 = 6;

/// One saved session.
#[derive(Clone)]
pub struct Project {
    /// The picture the session came from, when there is one.
    pub input: Option<PathBuf>,
    pub width: usize,
    pub height: usize,
    /// The colours the label map uses, in label order.
    pub palette: Vec<Rgba>,
    /// One palette index per pixel; -1 is transparent.
    pub labels: Vec<i32>,
    /// The settings the window shows.
    pub cfg: Config,
    pub upscale: u32,
    pub denoise: f64,
    /// The labels and colours before the first edit, when there were edits.
    pub origin: Option<Origin>,
}

impl Project {
    /// Write the session. `path` is replaced atomically: the bytes go to a
    /// neighbour file first, so a crash in the middle cannot destroy the
    /// previous save.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let bytes = self.encode()?;
        let tmp = path.with_extension("pspj-tmp");
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir)
                    .map_err(|e| format!("Cannot create {}: {}", dir.display(), e))?;
            }
        }
        {
            let mut file = std::fs::File::create(&tmp)
                .map_err(|e| format!("Cannot write {}: {}", tmp.display(), e))?;
            file.write_all(&bytes)
                .map_err(|e| format!("Cannot write {}: {}", tmp.display(), e))?;
        }
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("Cannot write {}: {}", path.display(), e)
        })
    }

    pub fn load(path: &Path) -> Result<Project, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("Cannot read {}: {}", path.display(), e))?;
        Project::decode(&bytes)
    }

    /// The whole file as bytes. Separated from `save` so the tests can round
    /// trip without touching the disk.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        if self.labels.len() != self.width * self.height {
            return Err("the label map does not match the size".to_string());
        }
        if self.palette.is_empty() || self.palette.len() > 256 {
            return Err("a project needs 1 to 256 colours".to_string());
        }
        let mut out: Vec<u8> = Vec::with_capacity(self.labels.len() / 4 + 1024);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());

        let path_bytes = self
            .input
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let path_bytes = path_bytes.into_bytes();
        out.extend_from_slice(&(path_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&path_bytes);

        out.extend_from_slice(&(self.width as u32).to_le_bytes());
        out.extend_from_slice(&(self.height as u32).to_le_bytes());

        out.extend_from_slice(&(self.palette.len() as u16).to_le_bytes());
        for c in &self.palette {
            out.extend_from_slice(&[c.r, c.g, c.b, c.a]);
        }
        out.extend_from_slice(&(self.cfg.palette.len() as u16).to_le_bytes());
        for c in &self.cfg.palette {
            out.extend_from_slice(&[c.r, c.g, c.b, c.a]);
        }

        write_labels(&mut out, &self.labels);
        write_settings(&mut out, &self.cfg, self.upscale, self.denoise);
        out.push(self.origin.is_some() as u8);
        if let Some(o) = &self.origin {
            out.extend(o.palette.iter().flat_map(|c| [c.r, c.g, c.b, c.a]));
            write_labels(&mut out, &o.labels);
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Project, String> {
        let mut r = Reader { data: bytes, at: 0 };
        if r.take(4)? != MAGIC {
            return Err("not a png2svg project file".to_string());
        }
        let version = r.u16()?;
        // A file from an older build still loads: the settings block only grew,
        // and the values it did not have fall back to their defaults.
        if !(1..=VERSION).contains(&version) {
            return Err(format!(
                "this project was written by another version (file {}, this build {})",
                version, VERSION
            ));
        }
        let path_len = r.u32()? as usize;
        let raw = r.take(path_len)?;
        let input = if raw.is_empty() {
            None
        } else {
            Some(PathBuf::from(String::from_utf8_lossy(raw).into_owned()))
        };
        let width = r.u32()? as usize;
        let height = r.u32()? as usize;
        if width == 0 || height == 0 || width > 20000 || height > 20000 {
            return Err("the project has no usable size".to_string());
        }
        let palette = r.colours()?;
        if palette.is_empty() {
            return Err("the project has no palette".to_string());
        }
        let fixed = r.colours()?;

        let total = width
            .checked_mul(height)
            .ok_or_else(|| "the project has no usable size".to_string())?;
        let labels = r.labels(total, palette.len())?;

        let (mut cfg, upscale, denoise) = read_settings(&mut r, version)?;
        cfg.palette = fixed;
        let origin = if version >= 5 && r.u8()? != 0 {
            let colour = |b: &[u8]| Rgba::new(b[0], b[1], b[2], b[3]);
            let before = r.take(palette.len() * 4)?.chunks_exact(4).map(colour).collect();
            Some(Origin { palette: before, labels: r.labels(total, palette.len())? })
        } else {
            None
        };
        Ok(Project {
            input,
            width,
            height,
            palette,
            labels,
            cfg,
            upscale,
            denoise,
            origin,
        })
    }
}

/// Where the window keeps what belongs to this machine rather than to a
/// document: the autosave copy and the window shape.
/// `%LOCALAPPDATA%\png2svg` on Windows, the temp folder anywhere else.
pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("png2svg")
}

/// Where the window keeps its own copy: `autosave.pspj` in `data_dir`.
pub fn autosave_path() -> PathBuf {
    data_dir().join("autosave.pspj")
}

/// Write the copy the window keeps while the user works.
pub fn save_autosave(project: &Project) -> Result<PathBuf, String> {
    let path = autosave_path();
    project.save(&path)?;
    Ok(path)
}

/// Drop the copy, e.g. when the user says the session is not worth keeping.
pub fn drop_autosave() {
    let _ = std::fs::remove_file(autosave_path());
}

// ------------------------------------------------------------------ settings --

/// A label map, run-length encoded.
fn write_labels(out: &mut Vec<u8>, labels: &[i32]) {
    let runs: Vec<&[i32]> = labels.chunk_by(|a, b| a == b).collect();
    out.extend_from_slice(&(runs.len() as u32).to_le_bytes());
    for run in runs {
        out.extend_from_slice(&run[0].to_le_bytes());
        out.extend_from_slice(&(run.len() as u32).to_le_bytes());
    }
}

fn write_settings(out: &mut Vec<u8>, cfg: &Config, upscale: u32, denoise: f64) {
    for v in [
        cfg.corner_deg,
        0.0, // two settings of the old tracer
        0.0,
        cfg.fit_error,
        cfg.min_area,
        cfg.tolerance,
        denoise,
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in [
        cfg.colors as u32,
        0, // a setting of the old tracer
        upscale,
        cfg.despeckle as u32,
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.push(match cfg.fit {
        FitMode::Spline => 0,
        FitMode::Polygon => 1,
    });
    out.push(match cfg.mode {
        Mode::Color => 0,
        Mode::Bw => 1,
    });
    out.push(cfg.optimize);
    out.push(cfg.precision as u8);
    out.push(cfg.kmeans.min(u8::MAX as u32) as u8);
    out.push(cfg.alpha_threshold);
    out.push(cfg.color_precision);
    out.push(if cfg.include_size { 1 } else { 0 });
    out.push(match cfg.preset {
        None => 0,
        Some(PresetKind::Logo) => 1,
        Some(PresetKind::Icon) => 2,
        Some(PresetKind::Photo) => 3,
        Some(PresetKind::Scan) => 4,
        Some(PresetKind::Lineart) => 5,
    });
    // Version 2 ends the block with these two, so a version 1 file is just
    // sixteen bytes shorter and loads unchanged.
    out.extend_from_slice(&cfg.seam_cover.to_le_bytes());
    out.extend_from_slice(&0f64.to_le_bytes()); // a setting of the old tracer
    out.push(if cfg.gradients { 1 } else { 0 });
    let place = |found: Option<usize>| found.unwrap_or(0) as u8;
    out.push(place(Format::ALL.iter().position(|f| *f == cfg.format)));
    out.extend_from_slice(&(cfg.png_size as u32).to_le_bytes());
    out.extend_from_slice(&cfg.width_mm.unwrap_or(0.0).to_le_bytes());
    let art = &cfg.art;
    out.push(place(Make::ALL.iter().position(|m| *m == art.make)));
    out.extend_from_slice(&art.border.to_le_bytes());
    let c = art.border_color;
    out.extend_from_slice(&[c.r, c.g, c.b, c.a, art.cut_line as u8, art.detail, art.paints]);
}

fn read_settings(r: &mut Reader<'_>, version: u16) -> Result<(Config, u32, f64), String> {
    let corner_deg = r.f64()?;
    let _ = (r.f64()?, r.f64()?);
    let fit_error = r.f64()?;
    let min_area = r.f64()?;
    let tolerance = r.f64()?;
    let denoise = r.f64()?;
    let colors = r.u32()? as usize;
    let _ = r.u32()?;
    let upscale = r.u32()?;
    let despeckle = r.u32()? as usize;
    let fit = match r.u8()? {
        0 => FitMode::Spline,
        1 => FitMode::Polygon,
        _ => return Err("unknown fit mode in the project".to_string()),
    };
    let mode = match r.u8()? {
        0 => Mode::Color,
        1 => Mode::Bw,
        _ => return Err("unknown colour mode in the project".to_string()),
    };
    let optimize = r.u8()?;
    let precision = r.u8()? as usize;
    let kmeans = r.u8()? as u32;
    let alpha_threshold = r.u8()?;
    let color_precision = r.u8()?;
    let include_size = r.u8()? != 0;
    let preset = match r.u8()? {
        0 => None,
        1 => Some(PresetKind::Logo),
        2 => Some(PresetKind::Icon),
        3 => Some(PresetKind::Photo),
        4 => Some(PresetKind::Scan),
        5 => Some(PresetKind::Lineart),
        _ => None,
    };
    // Version 1 ends here, so its files simply have no values for these two.
    let (seam_cover, _) = if version >= 2 {
        (r.f64()?, r.f64()?)
    } else {
        (0.0, 0.0)
    };
    let gradients = if version >= 3 { r.u8()? != 0 } else { false };
    let mut made = Config::default();
    if version >= 6 {
        made.format = Format::ALL.get(r.u8()? as usize).copied().unwrap_or_default();
        made.png_size = (r.u32()? as usize).min(crate::export::MAX_SIDE);
        made.width_mm = Some(r.f64()?).filter(|w| (0.1..=10_000.0).contains(w));
        made.art.make = Make::ALL.get(r.u8()? as usize).copied().unwrap_or_default();
        made.art.border = Some(r.f64()?).filter(|b| (0.0..=50.0).contains(b)).unwrap_or(made.art.border);
        let c = r.take(4)?;
        made.art.border_color = Rgba::new(c[0], c[1], c[2], c[3]);
        made.art.cut_line = r.u8()? != 0;
        made.art.detail = r.u8()?.clamp(1, 5);
        made.art.paints = r.u8()?.clamp(2, 64);
    }

    if !corner_deg.is_finite() || !(0.0..=180.0).contains(&corner_deg) {
        return Err("invalid corner angle in the project".to_string());
    }
    if version >= 4 && (!fit_error.is_finite() || fit_error <= 0.0) {
        return Err("invalid fit error in the project".to_string());
    }
    if !min_area.is_finite() || min_area < 0.0 {
        return Err("invalid min area in the project".to_string());
    }
    if !tolerance.is_finite() || tolerance < 0.0 {
        return Err("invalid tolerance in the project".to_string());
    }
    if !seam_cover.is_finite() || !(0.0..=2.0).contains(&seam_cover) {
        return Err("invalid seam cover in the project".to_string());
    }
    if !denoise.is_finite() || !(0.0..=4.0).contains(&denoise) {
        return Err("invalid denoise value in the project".to_string());
    }

    let mut cfg = made;
    cfg.corner_deg = corner_deg;
    // Up to version 3 this was the distance to a pixel staircase, ten times the
    // numbers of today.
    if version >= 4 {
        cfg.fit_error = fit_error;
    }
    cfg.min_area = min_area;
    cfg.tolerance = tolerance;
    cfg.seam_cover = seam_cover;
    cfg.gradients = gradients;
    cfg.colors = colors.clamp(2, 254);
    cfg.despeckle = despeckle;
    cfg.fit = fit;
    cfg.mode = mode;
    cfg.optimize = optimize.min(2);
    cfg.precision = precision.min(6);
    cfg.kmeans = kmeans;
    cfg.alpha_threshold = alpha_threshold;
    cfg.color_precision = color_precision.clamp(1, 8);
    cfg.include_size = include_size;
    cfg.preset = preset;
    Ok((cfg, upscale.clamp(1, 4), denoise))
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .at
            .checked_add(n)
            .ok_or_else(|| "the project file ends too early".to_string())?;
        if end > self.data.len() {
            return Err("the project file ends too early".to_string());
        }
        let slice = &self.data[self.at..end];
        self.at = end;
        Ok(slice)
    }
    /// What `write_labels` wrote.
    fn labels(&mut self, total: usize, colours: usize) -> Result<Vec<i32>, String> {
        let runs = self.u32()? as usize;
        let remaining = self.data.len().saturating_sub(self.at);
        if runs.saturating_mul(8) > remaining {
            return Err("the project file ends too early".to_string());
        }
        let mut labels: Vec<i32> = Vec::new();
        for _ in 0..runs {
            let value = self.i32()?;
            let len = self.u32()? as usize;
            let next_len = labels
                .len()
                .checked_add(len)
                .ok_or_else(|| "the label map is longer than the picture".to_string())?;
            if next_len > total {
                return Err("the label map is longer than the picture".to_string());
            }
            if value < -1 || value >= colours as i32 {
                return Err("a label points at a colour the palette does not have".to_string());
            }
            labels.resize(next_len, value);
        }
        if labels.len() != total {
            return Err("the label map is shorter than the picture".to_string());
        }
        Ok(labels)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(self.u32()? as i32)
    }
    fn f64(&mut self) -> Result<f64, String> {
        let b = self.take(8)?;
        Ok(f64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
    fn colours(&mut self) -> Result<Vec<Rgba>, String> {
        let count = self.u16()? as usize;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let b = self.take(4)?;
            out.push(Rgba {
                r: b[0],
                g: b[1],
                b: b[2],
                a: b[3],
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Project {
        let (w, h) = (6usize, 4usize);
        let mut labels = vec![0i32; w * h];
        for y in 1..3 {
            for x in 2..5 {
                labels[y * w + x] = 1;
            }
        }
        let mut cfg = Config::default();
        cfg.colors = 8;
        cfg.corner_deg = 80.0;
        cfg.seam_cover = 0.4;
        cfg.gradients = true;
        cfg.format = Format::Dxf;
        cfg.png_size = 4000;
        cfg.width_mm = Some(85.5);
        cfg.art.make = Make::Sticker;
        cfg.art.border = 7.5;
        cfg.art.border_color = Rgba::new(1, 2, 3, 255);
        cfg.art.cut_line = false;
        cfg.art.detail = 5;
        cfg.art.paints = 12;
        cfg.fit = FitMode::Polygon;
        cfg.palette = vec![Rgba { r: 9, g: 8, b: 7, a: 255 }];
        cfg.preset = Some(PresetKind::Logo);
        Project {
            input: Some(PathBuf::from("C:/pictures/logo.png")),
            width: w,
            height: h,
            palette: vec![
                Rgba { r: 255, g: 255, b: 255, a: 255 },
                Rgba { r: 0, g: 0, b: 0, a: 255 },
            ],
            labels,
            cfg,
            upscale: 2,
            denoise: 0.75,
            origin: None,
        }
    }

    #[test]
    fn a_project_round_trips_through_its_bytes() {
        let p = sample();
        let bytes = p.encode().unwrap();
        let back = Project::decode(&bytes).unwrap();
        assert_eq!(back.input, p.input);
        assert_eq!((back.width, back.height), (p.width, p.height));
        assert_eq!(back.labels, p.labels);
        assert_eq!(back.palette.len(), 2);
        assert_eq!(back.palette[1].r, 0);
        assert_eq!(back.cfg.palette.len(), 1, "the fixed palette survives");
        assert_eq!(back.cfg.colors, 8);
        assert_eq!(back.cfg.corner_deg, 80.0);
        assert_eq!(back.cfg.fit, FitMode::Polygon);
        assert_eq!(back.cfg.preset, Some(PresetKind::Logo));
        assert_eq!(back.upscale, 2);
        assert!((back.denoise - 0.75).abs() < 1e-9);
        assert!((back.cfg.seam_cover - 0.4).abs() < 1e-9);
        assert!(back.cfg.gradients, "the gradient switch survives");
        assert_eq!((back.cfg.format, back.cfg.png_size, back.cfg.width_mm), (Format::Dxf, 4000, Some(85.5)));
        assert_eq!(back.cfg.art, p.cfg.art);
    }

    /// What was there before the edits comes back as well: the borders are
    /// measured with it.
    #[test]
    fn the_state_before_the_edits_survives() {
        let mut p = sample();
        let before = Origin { labels: p.labels.clone(), palette: p.palette.clone() };
        p.labels.fill(0);
        p.palette[0] = Rgba::new(1, 2, 3, 255);
        p.origin = Some(before.clone());
        let back = Project::decode(&p.encode().unwrap()).unwrap().origin.expect("the origin");
        assert_eq!((back.labels, back.palette), (before.labels, before.palette));
    }

    /// A file from the build before the seam cover existed must still open: it
    /// is the same bytes, a little shorter, with an older version number.
    #[test]
    fn a_version_1_file_still_opens() {
        let bytes = sample().encode().unwrap();
        // Version 1 knows neither the two numbers nor the switch nor the state
        // before the edits: 16 + 1 + 1 bytes.
        let mut old = bytes[..bytes.len() - 18].to_vec();
        old[4] = 1;
        old[5] = 0;
        let back = Project::decode(&old).expect("version 1 must load");
        assert_eq!(back.cfg.seam_cover, 0.0, "an old file has no seam cover");
        assert!(!back.cfg.gradients, "and no gradient switch");
        assert_eq!(back.labels.len(), 24);
        assert_eq!(back.cfg.corner_deg, 80.0, "the rest is intact");
    }

    /// A version 2 file has the numbers but not the switch.
    #[test]
    fn a_version_2_file_keeps_its_numbers() {
        let bytes = sample().encode().unwrap();
        let mut old = bytes[..bytes.len() - 2].to_vec();
        old[4] = 2;
        old[5] = 0;
        let back = Project::decode(&old).expect("version 2 must load");
        assert!((back.cfg.seam_cover - 0.4).abs() < 1e-9);
        assert!(!back.cfg.gradients);
    }

    /// A version number from the future is refused with a sentence, not a
    /// panic or a half-loaded session.
    #[test]
    fn a_newer_file_is_refused() {
        let mut bytes = sample().encode().unwrap();
        bytes[4..6].copy_from_slice(&(VERSION + 1).to_le_bytes());
        match Project::decode(&bytes) {
            Ok(_) => panic!("a newer file must not load"),
            Err(err) => assert!(err.contains("version"), "{err}"),
        }
    }

    /// Runs of one value must not cost four bytes per pixel: this is what makes
    /// an autosave every few seconds cheap.
    #[test]
    fn runs_keep_a_flat_map_small() {
        let (w, h) = (400usize, 400usize);
        let mut labels = vec![0i32; w * h];
        labels[0] = 1;
        let p = Project {
            input: None,
            width: w,
            height: h,
            palette: vec![
                Rgba { r: 255, g: 255, b: 255, a: 255 },
                Rgba { r: 0, g: 0, b: 0, a: 255 },
            ],
            labels,
            cfg: Config::default(),
            upscale: 1,
            denoise: 0.0,
            origin: None,
        };
        let bytes = p.encode().unwrap();
        assert!(
            bytes.len() < 4000,
            "160k pixels became {} bytes",
            bytes.len()
        );
        assert_eq!(Project::decode(&bytes).unwrap().labels.len(), w * h);
    }

    #[test]
    fn a_foreign_or_broken_file_is_a_sentence() {
        assert!(Project::decode(b"not a project").is_err());
        let bytes = sample().encode().unwrap();
        for cut in [5usize, 20, bytes.len() / 2, bytes.len() - 3] {
            match Project::decode(&bytes[..cut]) {
                Ok(_) => panic!("a file cut at {cut} must not load"),
                Err(err) => assert!(!err.is_empty(), "a cut file must explain itself"),
            }
        }
        // Right shape, wrong label: impossible palette index.
        let mut p = sample();
        p.labels[0] = 7;
        let broken = p.encode().unwrap();
        assert!(Project::decode(&broken).is_err());
    }

    /// The window's own copy must land where `autosave_path` says and must be
    /// readable again. A real session on this machine is never touched.
    #[test]
    fn the_autosave_copy_lands_and_can_be_read_again() {
        let path = autosave_path();
        if path.exists() {
            return; // never clobber a session the user is working on
        }
        let p = sample();
        let saved = save_autosave(&p).expect("autosave must write");
        assert!(saved.exists());
        assert_eq!(Project::load(&saved).unwrap().labels, p.labels);
        drop_autosave();
        assert!(!saved.exists(), "dropping removes the copy");
    }

    /// The reader must follow the layout in the header of this file, not just
    /// agree with the writer. These bytes are assembled by hand.
    #[test]
    fn a_file_assembled_by_hand_loads() {
        let mut b: Vec<u8> = Vec::new();
        b.extend_from_slice(b"PSPJ");
        b.extend_from_slice(&1u16.to_le_bytes());
        let path = b"C:/x.png";
        b.extend_from_slice(&(path.len() as u32).to_le_bytes());
        b.extend_from_slice(path);
        b.extend_from_slice(&2u32.to_le_bytes()); // width
        b.extend_from_slice(&2u32.to_le_bytes()); // height
        b.extend_from_slice(&2u16.to_le_bytes()); // palette: white, black
        b.extend_from_slice(&[255, 255, 255, 255, 0, 0, 0, 255]);
        b.extend_from_slice(&0u16.to_le_bytes()); // no fixed palette
        b.extend_from_slice(&2u32.to_le_bytes()); // two runs
        b.extend_from_slice(&0i32.to_le_bytes());
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(&1i32.to_le_bytes());
        b.extend_from_slice(&2u32.to_le_bytes());
        for f in [55.0f64, 2.5, 35.0, 3.0, 6.0, 1.0, 0.5] {
            b.extend_from_slice(&f.to_le_bytes());
        }
        for u in [24u32, 0, 2, 6] {
            b.extend_from_slice(&u.to_le_bytes());
        }
        b.extend_from_slice(&[1, 0, 0, 2, 4, 8, 8, 1, 2]);

        let p = Project::decode(&b).expect("hand written file must load");
        assert_eq!(p.input, Some(PathBuf::from("C:/x.png")));
        assert_eq!(p.labels, vec![0, 0, 1, 1]);
        assert_eq!(p.palette.len(), 2);
        assert_eq!(p.cfg.colors, 24);
        assert_eq!(p.cfg.fit, FitMode::Polygon);
        assert_eq!(p.cfg.precision, 2);
        assert_eq!(p.upscale, 2);
        assert_eq!(p.cfg.preset, Some(PresetKind::Icon));
        assert!(p.cfg.include_size);
    }

    #[test]
    fn rejects_invalid_labels_and_settings() {
        // Negative label below -1 must be rejected.
        let mut p = sample();
        p.labels[0] = -2;
        let bytes = p.encode().unwrap();
        assert!(Project::decode(&bytes).is_err());

        // Non-finite or out-of-range float settings must be rejected.
        let mut p = sample();
        p.cfg.fit_error = f64::NAN;
        assert!(Project::decode(&p.encode().unwrap()).is_err());

        let mut p = sample();
        p.cfg.corner_deg = 250.0;
        assert!(Project::decode(&p.encode().unwrap()).is_err());

        let mut p = sample();
        p.cfg.seam_cover = 9.0;
        assert!(Project::decode(&p.encode().unwrap()).is_err());

        let mut p = sample();
        p.denoise = f64::INFINITY;
        assert!(Project::decode(&p.encode().unwrap()).is_err());

        // kmeans > 255 must saturate instead of wrapping to 0.
        let mut p = sample();
        p.cfg.kmeans = 256;
        let back = Project::decode(&p.encode().unwrap()).unwrap();
        assert_eq!(back.cfg.kmeans, 255);

        // precision is clamped to CLI range 0..=6.
        let mut p = sample();
        p.cfg.precision = 8;
        let back = Project::decode(&p.encode().unwrap()).unwrap();
        assert_eq!(back.cfg.precision, 6);
    }

    #[test]
    fn saving_writes_and_reloading_finds_the_same_session() {
        let dir = std::env::temp_dir().join("png2svg-project-test");
        let path = dir.join("session.pspj");
        let p = sample();
        p.save(&path).unwrap();
        let back = Project::load(&path).unwrap();
        assert_eq!(back.labels, p.labels);
        assert_eq!(back.cfg.corner_deg, 80.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
