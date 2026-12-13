//! Convert a whole folder of pictures with the window's settings.
//!
//! The window runs one file per frame instead of one long loop: the progress
//! bar moves, and the window still takes clicks while a run of thirty pictures
//! is going. The work per file is exactly what `png2svg convert` does -
//! decode, prepare, quantise, trace, write - so a batch and a single export of
//! the same picture with the same settings produce the same document.

use std::path::PathBuf;

use crate::cli::Config;

/// What the decoder can read. Only a filter for the folder listing: the format
/// is sniffed from the bytes, never from the name.
const EXTENSIONS: [&str; 3] = ["png", "jpg", "jpeg"];

/// One picture and the SVG it becomes.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub input: PathBuf,
    pub output: PathBuf,
}

/// What happened to one job.
#[derive(Clone, Debug)]
pub struct Done {
    pub input: PathBuf,
    pub output: PathBuf,
    /// `None` when the SVG was written.
    pub error: Option<String>,
    pub ms: u128,
    /// Size of the written document.
    pub bytes: usize,
}

impl Done {
    pub fn ok(&self) -> bool {
        self.error.is_none()
    }
}

/// The jobs for a list of picked paths, in path order. Anything that is not a
/// picture is dropped, so a filter that let a stray file through cannot make the
/// run fail halfway.
pub fn jobs_for(paths: &[PathBuf]) -> Vec<Job> {
    let mut jobs: Vec<Job> = paths
        .iter()
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
                    .unwrap_or(false)
        })
        .map(|p| Job {
            output: p.with_extension("svg"),
            input: p.clone(),
        })
        .collect();
    jobs.sort_by(|a, b| a.input.cmp(&b.input));
    jobs
}

/// Convert one picture and write its SVG next to it.
pub fn run_one(job: &Job, cfg: &Config) -> Done {
    let started = std::time::Instant::now();
    match convert(job, cfg) {
        Ok(bytes) => Done {
            input: job.input.clone(),
            output: job.output.clone(),
            error: None,
            ms: started.elapsed().as_millis(),
            bytes,
        },
        Err(e) => Done {
            input: job.input.clone(),
            output: job.output.clone(),
            error: Some(e),
            ms: started.elapsed().as_millis(),
            bytes: 0,
        },
    }
}

/// The pipeline for one file, without the command line around it.
fn convert(job: &Job, cfg: &Config) -> Result<usize, String> {
    let started = std::time::Instant::now();
    let bytes = std::fs::read(&job.input).map_err(|e| format!("Cannot read the file: {}", e))?;
    let img = crate::decode::decode_image(&bytes)?;
    crate::pipeline::timing("decode", started);
    // `prepare` applies upscale and blur and hands back the settings scaled to
    // the trace resolution, exactly as the command line does.
    let started = std::time::Instant::now();
    let (img, scaled) = crate::pipeline::prepare(&img, cfg);
    crate::pipeline::timing("prepare", started);
    let started = std::time::Instant::now();
    let mut q = crate::quantize::quantize(&img, &scaled.qopts(scaled.colors));
    if scaled.remove_background {
        crate::quantize::clear_border_components(&mut q.labels, q.width, q.height);
    }
    crate::pipeline::timing("quantise", started);
    let title = format!("generated locally by png2svg {}", crate::cli::VERSION);
    let (document, _layers) = crate::pipeline::render(&q, &scaled, Some(&title));
    std::fs::write(&job.output, document.as_bytes())
        .map_err(|e| format!("Cannot write {}: {}", job.output.display(), e))?;
    Ok(document.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("png2svg-batch-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_pictures_become_jobs() {
        let dir = temp_dir("pick");
        for name in ["b.PNG", "a.jpg", "note.txt", "C.jpeg"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let picked: Vec<PathBuf> = ["note.txt", "b.PNG", "a.jpg", "C.jpeg", "gone.png"]
            .iter()
            .map(|n| dir.join(n))
            .collect();

        let jobs = jobs_for(&picked);
        let names: Vec<String> = jobs
            .iter()
            .map(|j| j.input.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 3, "no text file, no missing file: {names:?}");
        assert!(names.contains(&"a.jpg".to_string()));
        assert!(names.contains(&"b.PNG".to_string()));
        assert!(names.contains(&"C.jpeg".to_string()));
        let b = jobs
            .iter()
            .find(|j| j.input.file_name().unwrap() == "b.PNG")
            .unwrap();
        assert_eq!(
            b.output.file_name().unwrap().to_string_lossy(),
            "b.svg",
            "the SVG sits next to the picture"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_picked_means_nothing_to_do() {
        let dir = temp_dir("none");
        std::fs::write(dir.join("readme.txt"), b"x").unwrap();
        assert!(jobs_for(&[dir.join("readme.txt")]).is_empty());
        assert!(jobs_for(&[]).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_picture_becomes_a_real_svg() {
        let dir = temp_dir("run");
        std::fs::copy(
            format!("{}/testdata/logo.png", env!("CARGO_MANIFEST_DIR")),
            dir.join("logo.png"),
        )
        .expect("fixture");
        let jobs = jobs_for(&[dir.join("logo.png")]);
        assert_eq!(jobs.len(), 1);

        let mut cfg = Config::default();
        cfg.colors = 4;
        let done = run_one(&jobs[0], &cfg);
        assert!(done.ok(), "{:?}", done.error);
        assert!(done.bytes > 100, "{} bytes", done.bytes);
        let svg = std::fs::read_to_string(dir.join("logo.svg")).unwrap();
        assert!(svg.starts_with("<?xml"), "{}", &svg[..svg.len().min(40)]);
        assert!(svg.contains("<path"), "no artwork");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_file_reports_instead_of_stopping_the_run() {
        let dir = temp_dir("broken");
        std::fs::write(dir.join("broken.png"), b"not a picture").unwrap();
        let jobs = jobs_for(&[dir.join("broken.png")]);
        let done = run_one(&jobs[0], &Config::default());
        assert!(!done.ok());
        assert!(done.error.unwrap().len() > 4);
        assert_eq!(done.bytes, 0);
        assert!(!dir.join("broken.svg").exists(), "nothing half-written");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
