//! Global low level keyboard hook used by the receiver.
//!
//! The receiver must see every keystroke no matter which control has focus,
//! because the sender simply "types" into the remote desktop session.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, MAPVK_VK_TO_CHAR};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, KBDLLHOOKSTRUCT, MSG, SetWindowsHookExW, HC_ACTION, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_SYSKEYDOWN,
};

static CHANNEL: OnceLock<Mutex<Sender<char>>> = OnceLock::new();
static RAW_EVENTS: AtomicU64 = AtomicU64::new(0);
static GOT_CHARS: AtomicU64 = AtomicU64::new(0);
static DEBUG_LEFT: AtomicU64 = AtomicU64::new(4);

/// (raw key-down events seen, characters handed to the receiver)
pub fn stats() -> (u64, u64) {
    (
        RAW_EVENTS.load(Ordering::Relaxed),
        GOT_CHARS.load(Ordering::Relaxed),
    )
}

/// Translate a hook record into the character it produced.
fn translate(kb: &KBDLLHOOKSTRUCT) -> Option<char> {
    // Injected with KEYEVENTF_UNICODE: vkCode is 0 and scanCode carries the
    // UTF-16 code unit. 0x04 (LLKHF_UNICODE) is the undocumented flag bit.
    if kb.vkCode == 0 || (kb.flags.0 & 0x04) != 0 {
        return char::from_u32(kb.scanCode as u32).filter(|c| !c.is_control());
    }
    let mapped = unsafe { MapVirtualKeyW(kb.vkCode, MAPVK_VK_TO_CHAR) };
    if mapped == 0 {
        return None;
    }
    let c = char::from_u32((mapped & 0xFFFF) as u32)?;
    if c.is_control() {
        return None;
    }
    Some(c.to_ascii_lowercase())
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let msg = wparam.0 as u32;
        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            RAW_EVENTS.fetch_add(1, Ordering::Relaxed);
            if DEBUG_LEFT.load(Ordering::Relaxed) > 0 {
                DEBUG_LEFT.fetch_sub(1, Ordering::Relaxed);
                crate::log::write(&format!(
                    "hook event: vk={:#x} scan={:#x} flags={:#x} -> {:?}",
                    kb.vkCode,
                    kb.scanCode,
                    kb.flags.0,
                    translate(kb)
                ));
            }
            if let Some(c) = translate(kb) {
                GOT_CHARS.fetch_add(1, Ordering::Relaxed);
                if let Some(tx) = CHANNEL.get() {
                    if let Ok(tx) = tx.lock() {
                        let _ = tx.send(c);
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Install the hook on a dedicated thread and stream characters into `tx`.
pub fn spawn_key_capture(tx: Sender<char>) -> Result<(), String> {
    CHANNEL
        .set(Mutex::new(tx))
        .map_err(|_| "key capture already started".to_string())?;
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    std::thread::Builder::new()
        .name("key-hook".into())
        .spawn(move || unsafe {
            crate::log::write("hook thread started");
            let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0) {
                Ok(h) => h,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("SetWindowsHookExW 失败: {e}")));
                    return;
                }
            };
            crate::log::write(&format!("hook installed hhook={:?}", hook.0));
            let _ = ready_tx.send(Ok(()));
            let mut msg = MSG::default();
            loop {
                let r = GetMessageW(&mut msg, None, 0, 0);
                if r.0 <= 0 {
                    crate::log::write(&format!("hook message loop exit ret={}", r.0));
                    break;
                }
            }
            let _ = windows::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(hook);
        })
        .map_err(|e| format!("无法创建钩子线程: {e}"))?;
    match ready_rx.recv_timeout(std::time::Duration::from_secs(5)) {
        Ok(r) => r,
        Err(_) => Err("键盘钩子初始化超时".into()),
    }
}
