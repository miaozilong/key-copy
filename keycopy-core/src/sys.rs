//! Windows odds and ends: DPI awareness, foreground window queries, clipboard.

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetForegroundWindow, GetSystemMetrics, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow,
    SM_CXSCREEN, SM_CYSCREEN, SW_RESTORE,
};

/// Make the process per-monitor DPI aware so that the coordinates the user
/// reads from the screen and the coordinates GDI returns are the same pixels.
pub fn set_dpi_aware() {
    unsafe {
        let _: BOOL = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .map(|_| BOOL(1))
            .unwrap_or(BOOL(0));
    }
}

pub fn screen_size() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

pub fn foreground_title() -> String {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

/// True when the current foreground window belongs to this process, i.e. the
/// injection would end up in our own GUI instead of the remote desktop window.
pub fn foreground_is_self() -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return true;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

/// Directory that contains the running executable.
pub fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

fn window_title(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

/// Find the first visible top level window whose title contains `needle`.
pub fn find_window_by_title(needle: &str) -> Option<HWND> {
    struct Ctx<'a> {
        needle: &'a str,
        found: Option<HWND>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        if unsafe { IsWindowVisible(hwnd).as_bool() } {
            let title = window_title(hwnd);
            if !title.is_empty() && title.to_lowercase().contains(&ctx.needle.to_lowercase()) {
                ctx.found = Some(hwnd);
                return BOOL(0); // stop enumerating
            }
        }
        BOOL(1)
    }
    let mut ctx = Ctx {
        needle,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.found
}

/// Force `hwnd` into the foreground (with the usual AttachThreadInput fallback).
pub fn force_foreground(hwnd: HWND) -> bool {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        if GetForegroundWindow() == hwnd {
            return true;
        }
        let _ = SetForegroundWindow(hwnd);
        std::thread::sleep(std::time::Duration::from_millis(150));
        if GetForegroundWindow() == hwnd {
            return true;
        }
        let fg = GetForegroundWindow();
        let mut pid = 0u32;
        let ft = GetWindowThreadProcessId(fg, Some(&mut pid));
        let me = GetCurrentThreadId();
        let _ = AttachThreadInput(me, ft, true);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = AttachThreadInput(me, ft, false);
        std::thread::sleep(std::time::Duration::from_millis(200));
        GetForegroundWindow() == hwnd
    }
}

/// Focus the first window whose title contains `needle`.
pub fn focus_window_by_title(needle: &str) -> Option<(HWND, String)> {
    let hwnd = find_window_by_title(needle)?;
    let title = window_title(hwnd);
    if force_foreground(hwnd) {
        Some((hwnd, title))
    } else {
        None
    }
}

/// Show a native message box (used when the GUI itself cannot start).
pub fn message_box(text: &str) {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let text = HSTRING::from(text);
    let caption = HSTRING::from("key-copy");
    unsafe {
        MessageBoxW(None, &text, &caption, MB_OK | MB_ICONERROR);
    }
}

/// Bring the top level window that sits under `(x, y)` to the foreground.
///
/// The sender uses this to focus "the window that shows the QR code" - which is
/// the receiver window itself when both run on one machine, or the remote
/// desktop client window when the receiver runs on another machine.
pub fn activate_window_at(x: i32, y: i32) -> Option<String> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, WindowFromPoint, GA_ROOT};
    unsafe {
        let child = WindowFromPoint(POINT { x, y });
        if child.0.is_null() {
            return None;
        }
        let root = GetAncestor(child, GA_ROOT);
        let target = if root.0.is_null() { child } else { root };
        let title = window_title(target);
        if force_foreground(target) {
            Some(title)
        } else {
            None
        }
    }
}
