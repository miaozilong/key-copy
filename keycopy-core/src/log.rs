//! Tiny append-only file logger, so the release build (no console window)
//! still leaves a trace behind when something goes wrong.
//!
//! The file is opened for every line (append + close) so that an external
//! viewer / tail can always read it while the program is running.

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

static PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn init(path: impl Into<PathBuf>) {
    let path = path.into();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // create the file (with BOM so Notepad shows the Chinese text correctly)
    if !path.exists() {
        if let Ok(mut f) = std::fs::File::create(&path) {
            let _ = f.write_all(&[0xEF, 0xBB, 0xBF]);
        }
    }
    let _ = PATH.set(path);
}

pub fn path() -> Option<&'static PathBuf> {
    PATH.get()
}

pub fn write(line: &str) {
    let Some(path) = PATH.get() else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "[{}] {}", crate::stats::now_clock(), line);
    }
}

#[macro_export]
macro_rules! logln {
    ($($arg:tt)*) => {{
        let s = format!($($arg)*);
        $crate::log::write(&s);
        // never panic when there is no console (double-clicked exe)
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), "{s}");
    }};
}

/// Route panics into the log file so a silent crash still leaves a trace.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "?".to_string());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic payload".to_string()
        };
        write(&format!("PANIC at {location}: {msg}"));
        let bt = std::backtrace::Backtrace::force_capture();
        write(&format!("backtrace:\n{bt}"));
    }));
}
