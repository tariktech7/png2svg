//! Detaching the console window.
//!
//! `png2svg.exe` is built as a console program so `png2svg convert ...` can
//! print to a terminal. Double-clicked, Windows gives such a program a black
//! console window next to the editor. When the console belongs to this process
//! alone it is removed; when it is shared with a shell (the user typed
//! `png2svg` in cmd or PowerShell) it is left alone, because closing it would
//! close their terminal.

/// Remove the console window if this process is its only user.
pub fn detach_if_alone() {
    #[cfg(windows)]
    #[allow(unsafe_code)]
    unsafe {
        use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};

        // No console at all (started by Explorer after a previous detach, or
        // built as a GUI program): nothing to do.
        let mut list = [0u32; 2];
        let count = GetConsoleProcessList(list.as_mut_ptr(), list.len() as u32);
        if count == 1 {
            FreeConsole();
        }
    }
}
