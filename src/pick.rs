//! Asking the user for a file, for the command line.
//!
//! The dialog itself lives in [`crate::dialog`] and is the Windows one. This
//! module exists so `--pick` keeps working exactly as before while the
//! PowerShell helper it used to start is gone.

use std::path::PathBuf;

/// Ask the user for an image file.
///
/// `Ok(Some(path))` - a file was chosen and exists.
/// `Ok(None)` - the user cancelled.
/// `Err(message)` - the dialog could not be shown at all (no desktop session).
pub fn pick_image() -> Result<Option<PathBuf>, String> {
    if !cfg!(target_os = "windows") {
        return Err("the file dialog is only wired up on Windows; \
                    start the editor and open the image there"
            .to_string());
    }
    Ok(crate::dialog::open_image())
}
