//! Convert a whole folder of pictures with the window's settings.
//!
//! The window runs one file at a time on a worker thread: the progress bar
//! moves, and the window still takes clicks while a run of thirty pictures is
//! going. The work per file is exactly what `png2svg convert` does -
//! decode, prepare, quantise, trace, write - so a batch and a single export of
//! the same picture with the same settings produce the same document.

use std::path::PathBuf;
use std::io::Write;

use crate::cli::Config;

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
pub fn jobs_for(paths: &[PathBuf], cfg: &Config) -> Vec<Job> {
    let mut inputs: Vec<PathBuf> = paths
        .iter()
        .filter(|p| p.is_file() && crate::decode::is_picture(p))
        .cloned()
        .collect();
    inputs.sort();
    inputs.dedup();
    // The same naming as the command line: logo.png and logo.jpg do not write
    // over each other.
    crate::files::outputs(&Config { inputs, output: None, out_dir: None, ..cfg.clone() })
        .into_iter()
        .map(|(input, output)| Job { input, output })
        .collect()
}

/// Convert one picture. A skipped existing destination returns `None`.
pub fn run_one(job: &Job, cfg: &Config, overwrite: bool) -> Option<Done> {
    let started = std::time::Instant::now();
    match convert(job, cfg, overwrite) {
        Ok(None) => None,
        Ok(Some(bytes)) => Some(Done {
            input: job.input.clone(),
            output: job.output.clone(),
            error: None,
            ms: started.elapsed().as_millis(),
            bytes,
        }),
        Err(e) => Some(Done {
            input: job.input.clone(),
            output: job.output.clone(),
            error: Some(e),
            ms: started.elapsed().as_millis(),
            bytes: 0,
        }),
    }
}

/// The pipeline for one file, without the command line around it.
fn convert(job: &Job, cfg: &Config, overwrite: bool) -> Result<Option<usize>, String> {
    let started = std::time::Instant::now();
    let bytes = std::fs::read(&job.input).map_err(|e| format!("Cannot read the file: {}", e))?;
    let img = crate::decode::decode_image(&bytes)?;
    crate::pipeline::timing("decode", started);
    let r = crate::pipeline::reduce(&img, cfg);
    let name = job.input.file_stem().unwrap_or_default().to_string_lossy();
    let document = crate::export::convert(&r, &name)?.bytes;
    let write = if overwrite {
        std::fs::write(&job.output, &document)
    } else {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&job.output) {
            Ok(mut file) => file.write_all(&document),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(None),
            Err(e) => Err(e),
        }
    };
    write.map_err(|e| format!("Cannot write {}: {}", job.output.display(), e))?;
    Ok(Some(document.len()))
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

        let jobs = jobs_for(&picked, &Config::default());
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
        assert!(jobs_for(&[dir.join("readme.txt")], &Config::default()).is_empty());
        assert!(jobs_for(&[], &Config::default()).is_empty());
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
        let jobs = jobs_for(&[dir.join("logo.png")], &Config::default());
        assert_eq!(jobs.len(), 1);

        let mut cfg = Config::default();
        cfg.colors = 4;
        let done = run_one(&jobs[0], &cfg, false).unwrap();
        assert!(done.ok(), "{:?}", done.error);
        assert!(done.bytes > 100, "{} bytes", done.bytes);
        let svg = std::fs::read_to_string(dir.join("logo.svg")).unwrap();
        assert!(svg.starts_with("<?xml"), "{}", &svg[..svg.len().min(40)]);
        assert!(svg.contains("<path"), "no artwork");
        assert!(run_one(&jobs[0], &cfg, false).is_none());
        assert_eq!(std::fs::read_to_string(dir.join("logo.svg")).unwrap(), svg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_file_reports_instead_of_stopping_the_run() {
        let dir = temp_dir("broken");
        std::fs::write(dir.join("broken.png"), b"not a picture").unwrap();
        let jobs = jobs_for(&[dir.join("broken.png")], &Config::default());
        let done = run_one(&jobs[0], &Config::default(), false).unwrap();
        assert!(!done.ok());
        assert!(done.error.unwrap().len() > 4);
        assert_eq!(done.bytes, 0);
        assert!(!dir.join("broken.svg").exists(), "nothing half-written");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
