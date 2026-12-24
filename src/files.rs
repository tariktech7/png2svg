//! From what was typed to a list of files: wildcards, folders and where each
//! result goes.
//!
//! On Linux the shell turns `*.png` into names. PowerShell and cmd hand the
//! star to the program, so png2svg has to do it, or the most obvious batch
//! command fails on the one system the window runs on.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::cli::Config;

/// The name that means standard input, or standard output for `-o`.
pub const STDIO: &str = "-";

pub fn is_stdio(path: &Path) -> bool {
    path.as_os_str() == STDIO
}

/// Does `name` match `pattern`? `*` is any run, `?` one character. Case does
/// not count, like everywhere else on Windows.
pub fn matches(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut i, mut j) = (0, 0);
    // Where the last star was, and how much of the name it has taken so far.
    let mut star: Option<(usize, usize)> = None;
    while j < n.len() {
        if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if let Some((at, taken)) = star {
            star = Some((at, taken + 1));
            i = at + 1;
            j = taken + 1;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

/// The pictures in a folder whose name matches, in name order.
fn pictures_in(
    dir: &Path,
    pattern: &str,
    recursive: bool,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let real = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(real)
        .map_err(|e| format!("cannot read folder {}: {}", real.display(), e))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    let mut folders = Vec::new();
    for entry in entries {
        let path = dir.join(entry.file_name());
        // The type of the entry itself: a link to a parent folder is not
        // followed, so a loop cannot keep this going forever.
        match entry.file_type() {
            Ok(t) if t.is_dir() => folders.push(path),
            Ok(_) if crate::decode::is_picture(&path)
                && matches(pattern, &entry.file_name().to_string_lossy()) =>
            {
                out.push(path)
            }
            _ => {}
        }
    }
    if recursive {
        for folder in folders {
            pictures_in(&folder, pattern, true, out)?;
        }
    }
    Ok(())
}

/// Turn the typed inputs into files, and name the folders they were found
/// under, so `--out-dir` can keep the structure below them. A plain file name
/// is passed on as it is: whether it can be read is the converter's question.
pub fn expand(typed: &[PathBuf], recursive: bool) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let mut files = Vec::new();
    let mut roots = Vec::new();
    for path in typed {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let wild = (name.contains('*') || name.contains('?')) && !path.exists();
        if !wild && !path.is_dir() {
            files.push(path.clone());
            continue;
        }
        let (root, pattern) = if wild {
            (path.parent().unwrap_or(Path::new("")).to_path_buf(), name.as_str())
        } else {
            (path.clone(), "*")
        };
        let before = files.len();
        pictures_in(&root, pattern, recursive, &mut files)?;
        if files.len() == before {
            return Err(format!(
                "no pictures found for '{}'{}",
                path.display(),
                if recursive { "" } else { " (--recursive also looks in subfolders)" }
            ));
        }
        roots.push(root);
    }
    let mut seen = HashSet::new();
    files.retain(|f| is_stdio(f) || seen.insert(f.clone()));
    Ok((files, roots))
}

/// Where one input goes on its own, not looking at the others.
pub fn output_for(input: &Path, cfg: &Config) -> PathBuf {
    if let Some(o) = &cfg.output {
        return o.clone();
    }
    if is_stdio(input) {
        return PathBuf::from(STDIO);
    }
    let target = match &cfg.out_dir {
        Some(dir) => {
            let below = cfg
                .roots
                .iter()
                .find_map(|r| input.strip_prefix(r).ok().filter(|p| {
                    p.is_relative() && p.components().all(|c| {
                        matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)
                    })
                }))
                .or_else(|| input.file_name().map(Path::new))
                .unwrap_or(input);
            dir.join(below)
        }
        None => input.to_path_buf(),
    };
    let made = target.with_extension(cfg.format.extension());
    // A PNG of a PNG must not take its place.
    if made == *input {
        let stem = input.file_stem().unwrap_or_default().to_string_lossy();
        return made.with_file_name(format!("{stem}-new.{}", cfg.format.extension()));
    }
    made
}

/// Every input with its output. `logo.png` and `logo.jpg` both want to become
/// `logo.svg`; the second one gets `logo-jpg.svg` instead of silently writing
/// over the first.
pub fn outputs(cfg: &Config) -> Vec<(PathBuf, PathBuf)> {
    let mut taken: HashSet<String> = HashSet::new();
    cfg.inputs
        .iter()
        .map(|input| {
            let plain = output_for(input, cfg);
            let mut out = plain.clone();
            let mut n = 1;
            while !is_stdio(&out) && !taken.insert(out.to_string_lossy().to_lowercase()) {
                let stem = plain.file_stem().unwrap_or_default().to_string_lossy();
                let from = input.extension().unwrap_or_default().to_string_lossy().to_lowercase();
                let count = if n > 1 { format!("-{n}") } else { String::new() };
                let ext = plain.extension().unwrap_or_default().to_string_lossy();
                out = plain.with_file_name(format!("{stem}-{from}{count}.{ext}"));
                n += 1;
            }
            (input.clone(), out)
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FileId {
    volume: u32,
    high: u32,
    low: u32,
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn file_id(path: &Path) -> std::io::Result<FileId> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    };

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    // SAFETY: `file` owns the handle for the duration of the call, and `info`
    // is a plain C output struct initialized to zero.
    unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(file.as_raw_handle() as isize, &mut info) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(FileId {
            volume: info.dwVolumeSerialNumber,
            high: info.nFileIndexHigh,
            low: info.nFileIndexLow,
        })
    }
}

#[cfg(not(windows))]
fn file_id(_path: &Path) -> std::io::Result<FileId> {
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "file identity by handle is only supported on Windows",
    ))
}

/// Check the whole write plan before starting any worker. Existing hard links
/// need a file identity in addition to the name used for new destinations.
pub fn validate_outputs(cfg: &Config, work: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let destinations = work.iter().map(|(_, output)| output)
        .chain(cfg.preview.as_ref())
        .chain(cfg.compare.as_ref());
    let mut names = HashMap::new();
    let mut files = HashMap::new();
    let mut stdout = false;
    for (path, output) in cfg.inputs.iter().map(|p| (p, false))
        .chain(destinations.map(|p| (p, true)))
    {
        if is_stdio(path) {
            if output && std::mem::replace(&mut stdout, true) {
                return Err("only one result can go to standard output".into());
            }
            continue;
        }
        let identify_error = |e| format!("cannot identify {}: {e}", path.display());
        let resolved = resolve_destination(path).map_err(identify_error)?;
        let key = if cfg!(windows) {
            resolved.to_string_lossy().to_lowercase().into()
        } else {
            resolved.into_os_string()
        };
        let identity = match file_id(path) {
            Ok(id) => Some(id),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(identify_error(e)),
        };
        let conflict = names.get(&key)
            .or_else(|| identity.as_ref().and_then(|id| files.get(id)));
        if let (true, Some(other)) = (output, conflict) {
            return Err(format!("output {} refers to the same file as {}", path.display(), other));
        }
        names.insert(key, path.display().to_string());
        if let Some(id) = identity {
            files.insert(id, path.display().to_string());
        }
    }
    if stdout && (cfg.json || cfg.report) {
        return Err("a result already goes to standard output; use file paths with --json or --report".into());
    }
    Ok(())
}

fn resolve_destination(path: &Path) -> std::io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut existing = absolute.as_path();
    loop {
        match std::fs::canonicalize(existing) {
            Ok(mut resolved) => {
                let below = absolute.strip_prefix(existing).unwrap();
                if !below.as_os_str().is_empty() {
                    resolved.push(below);
                }
                return Ok(resolved);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && existing.parent().is_some() => {
                existing = existing.parent().unwrap();
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str, files: &[&str]) -> Self {
            let dir = std::env::temp_dir().join(format!("png2svg-files-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for f in files {
                let path = dir.join(f);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"x").unwrap();
            }
            Scratch(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(root: &Path, files: &[PathBuf]) -> Vec<String> {
        files
            .iter()
            .map(|f| f.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
            .collect()
    }

    #[test]
    fn stars_and_question_marks() {
        for (pattern, name, want) in [
            ("*.png", "Logo.PNG", true),
            ("*.png", "logo.jpg", false),
            ("a*b*c", "a-b-b-c", true),
            ("a*b*c", "a-b-b", false),
            ("icon-?.png", "icon-1.png", true),
            ("icon-?.png", "icon-10.png", false),
            ("*", "", true),
        ] {
            assert_eq!(matches(pattern, name), want, "{pattern} on {name}");
        }
    }

    #[test]
    fn wildcards_and_folders_become_pictures() {
        let s = Scratch::new("expand", &["b.png", "a.PNG", "c.jpg", "note.txt", "sub/d.png"]);
        let (files, _) = expand(&[s.0.join("*.png")], false).unwrap();
        assert_eq!(names(&s.0, &files), ["a.PNG", "b.png"]);
        let (files, _) = expand(&[s.0.clone()], true).unwrap();
        assert_eq!(names(&s.0, &files), ["a.PNG", "b.png", "c.jpg", "sub/d.png"]);
        // Named twice is converted once.
        let (files, _) = expand(&[s.0.join("b.png"), s.0.join("b*")], false).unwrap();
        assert_eq!(names(&s.0, &files), ["b.png"]);
        assert!(expand(&[s.0.join("*.gif")], false).unwrap_err().contains("no pictures"));
    }

    #[test]
    fn an_output_folder_keeps_the_structure_below_the_input() {
        let s = Scratch::new("outdir", &["in/a.png", "in/deep/b.png"]);
        let mut cfg = Config::default();
        (cfg.inputs, cfg.roots) = expand(&[s.0.join("in")], true).unwrap();
        cfg.out_dir = Some(PathBuf::from("svg"));
        let outs: Vec<PathBuf> = outputs(&cfg).into_iter().map(|(_, o)| o).collect();
        assert_eq!(outs, [Path::new("svg").join("a.svg"), Path::new("svg").join("deep").join("b.svg")]);
    }

    #[test]
    fn two_pictures_with_one_name_do_not_overwrite_each_other() {
        let mut cfg = Config::default();
        cfg.inputs = ["logo.png", "logo.jpg", "LOGO.jpeg"].map(PathBuf::from).to_vec();
        let outs: Vec<String> = outputs(&cfg).iter().map(|(_, o)| o.display().to_string()).collect();
        assert_eq!(outs, ["logo.svg", "logo-jpg.svg", "LOGO-jpeg.svg"]);
    }

    #[test]
    fn the_write_plan_rejects_input_links_and_shared_destinations() {
        let scratch = Scratch::new("collision", &["source.png"]);
        let source = scratch.0.join("source.png");
        let link = scratch.0.join("alias.svg");
        std::fs::hard_link(&source, &link).unwrap();
        let mut cfg = Config {
            inputs: vec![source.clone()],
            output: Some(link),
            ..Config::default()
        };
        assert!(validate_outputs(&cfg, &outputs(&cfg)).unwrap_err().contains("same file"));
        assert_eq!(std::fs::read(&source).unwrap(), b"x");

        cfg.output = Some(scratch.0.join("new/output.svg"));
        cfg.preview = Some(scratch.0.join("./new/output.svg"));
        assert!(validate_outputs(&cfg, &outputs(&cfg)).unwrap_err().contains("same file"));
        cfg.preview = Some(scratch.0.join("new/preview.png"));
        assert!(validate_outputs(&cfg, &outputs(&cfg)).is_ok());
    }
}
