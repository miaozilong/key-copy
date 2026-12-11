//! Keyboard injection: the sender "types" the hex frames into the remote
//! desktop window, which forwards them to the receiver on the other side.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, VIRTUAL_KEY,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InjectMode {
    /// `KEYEVENTF_UNICODE`: exact characters, independent of keyboard layout.
    Unicode,
    /// Physical virtual-key presses: best compatibility with remote desktop
    /// clients (RustDesk / ToDesk / AnyDesk ...) which only forward VK codes.
    VirtualKey,
}

impl InjectMode {
    pub fn label(&self) -> &'static str {
        match self {
            InjectMode::Unicode => "Unicode 字符注入",
            InjectMode::VirtualKey => "虚拟键注入(兼容远控)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendOutcome {
    Completed,
    Stopped,
}

fn vk_for_char(c: char) -> Option<(u16, bool)> {
    // returns (virtual key, needs_shift)
    match c {
        '0'..='9' => Some((c as u16, false)),
        'a'..='z' => Some((c.to_ascii_uppercase() as u16, false)),
        'A'..='Z' => Some((c as u16, true)),
        '/' => Some((0xBF, false)), // VK_OEM_2
        ';' => Some((0xBA, false)), // VK_OEM_1
        '.' => Some((0xBE, false)), // VK_OEM_PERIOD
        ',' => Some((0xBC, false)), // VK_OEM_COMMA
        '-' => Some((0xBD, false)), // VK_OEM_MINUS
        '=' => Some((0xBB, false)), // VK_OEM_PLUS
        _ => None,
    }
}

fn make_key(vk: u16, scan: u16, up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn make_unicode(unit: u16, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn push_char(out: &mut Vec<INPUT>, c: char, mode: InjectMode) -> Result<(), String> {
    match mode {
        InjectMode::Unicode => {
            let mut buf = [0u16; 2];
            for unit in c.encode_utf16(&mut buf) {
                out.push(make_unicode(*unit, false));
                out.push(make_unicode(*unit, true));
            }
            Ok(())
        }
        InjectMode::VirtualKey => {
            let (vk, shift) =
                vk_for_char(c).ok_or_else(|| format!("字符 {c:?} 无法用虚拟键发送"))?;
            let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
            let shift_scan = 0x2Au16; // VK_SHIFT scancode
            if shift {
                out.push(make_key(0x10, shift_scan, false));
            }
            out.push(make_key(vk, scan, false));
            out.push(make_key(vk, scan, true));
            if shift {
                out.push(make_key(0x10, shift_scan, true));
            }
            Ok(())
        }
    }
}

fn flush(inputs: &[INPUT]) -> Result<(), String> {
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(format!(
            "SendInput 只发送了 {} / {} 个事件 (窗口可能失去焦点或被 UIPI 拦截)",
            sent,
            inputs.len()
        ));
    }
    Ok(())
}

/// Type `text`, checking `stop` between characters.
pub fn send_text(
    text: &str,
    mode: InjectMode,
    interval: Duration,
    stop: &AtomicBool,
    mut on_progress: impl FnMut(usize),
) -> Result<SendOutcome, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut batch: Vec<INPUT> = Vec::with_capacity(16);
    for (i, c) in chars.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return Ok(SendOutcome::Stopped);
        }
        push_char(&mut batch, *c, mode)?;
        let last = i + 1 == chars.len();
        if interval.is_zero() {
            // no pacing requested: send in batches to cut syscall overhead
            if batch.len() >= 16 || last {
                flush(&batch)?;
                batch.clear();
            }
        } else {
            // exact per-character pacing, remote desktops drop events otherwise
            flush(&batch)?;
            batch.clear();
            std::thread::sleep(interval);
        }
        if i % 64 == 0 {
            on_progress(i);
        }
    }
    on_progress(chars.len());
    Ok(SendOutcome::Completed)
}

/// Single key press helper (used by "test" buttons).
pub fn send_test(mode: InjectMode) -> Result<(), String> {
    let stop = AtomicBool::new(false);
    send_text("/init;", mode, Duration::from_millis(5), &stop, |_| {})?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_protocol_char_has_a_vk() {
        for c in "0123456789abcdefhde/;".chars() {
            assert!(vk_for_char(c).is_some(), "no vk for {c}");
        }
        // full lowercase alphabet must be typeable (frame bodies use types h/d/e)
        for c in 'a'..='z' {
            assert!(vk_for_char(c).is_some(), "no vk for {c}");
        }
    }
}
