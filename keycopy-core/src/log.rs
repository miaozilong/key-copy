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
        println!("{s}");
    }};
}
