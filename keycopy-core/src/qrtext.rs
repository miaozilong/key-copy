//! The payload of the QR code shown by the receiver.
//!
//! * idle            -> `init`
//! * receiving       -> `receving|<sid>|<next_block>|<total_blocks>|<ok|err>`
//! * finished        -> `done|<sid>|<total_blocks>|<ok|err>`
//!
//! `sid` is lowercase hex, block counters are decimal.  The receiver rewrites
//! the QR code the moment a block is accepted, so the sender only has to watch
//! the QR code to learn which block the receiver expects next.

use crate::proto::DEFAULT_CHUNK;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrState {
    Init,
    Receiving {
        sid: u32,
        next: u32,
        total: u32,
        ok: bool,
    },
    Done {
        sid: u32,
        total: u32,
        ok: bool,
    },
}

impl QrState {
    pub fn text(&self) -> String {
        match self {
            QrState::Init => "init".to_string(),
            QrState::Receiving {
                sid,
                next,
                total,
                ok,
            } => format!(
                "receving|{:08x}|{}|{}|{}",
                sid,
                next,
                total,
                if *ok { "ok" } else { "err" }
            ),
            QrState::Done { sid, total, ok } => format!(
                "done|{:08x}|{}|{}",
                sid,
                total,
                if *ok { "ok" } else { "err" }
            ),
        }
    }

    pub fn parse(text: &str) -> Option<QrState> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        if t.eq_ignore_ascii_case("init") {
            return Some(QrState::Init);
        }
        let parts: Vec<String> = t
            .split(|c| c == '|' || c == ';' || c == ',')
            .map(|s| s.trim().to_string())
            .collect();
        let head = parts.first()?.to_ascii_lowercase();
        // accept both spellings, the spec says "receving"
        if head == "receving" || head == "receiving" {
            if parts.len() < 5 {
                return None;
            }
            let sid = u32::from_str_radix(&parts[1], 16).ok()?;
            let next = parts[2].parse::<u32>().ok()?;
            let total = parts[3].parse::<u32>().ok()?;
            let ok = matches!(parts[4].to_ascii_lowercase().as_str(), "ok" | "1" | "true");
            return Some(QrState::Receiving {
                sid,
                next,
                total,
                ok,
            });
        }
        if head == "done" || head == "finished" {
            if parts.len() < 4 {
                return None;
            }
            let sid = u32::from_str_radix(&parts[1], 16).ok()?;
            let total = parts[2].parse::<u32>().ok()?;
            let ok = matches!(parts[3].to_ascii_lowercase().as_str(), "ok" | "1" | "true");
            return Some(QrState::Done { sid, total, ok });
        }
        None
    }
}

/// Render a QR code into an RGBA buffer (no external image crate needed).
///
/// `pixels` is the desired edge length of the result.  Returns `(size, rgba)`.
pub fn render_qr(text: &str, pixels: u32) -> Result<(u32, Vec<u8>), String> {
    let code = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M)
        .map_err(|e| format!("qr encode: {e}"))?;
    let colors = code.to_colors();
    let modules = code.width() as u32;
    let quiet = 3u32; // modules of white border, spec minimum is 4 but 3 keeps it big
    let total_modules = modules + quiet * 2;
    let scale = (pixels / total_modules).max(1);
    let size = total_modules * scale;
    let mut buf = vec![0u8; (size * size * 4) as usize];
    // background
    for px in buf.chunks_exact_mut(4) {
        px.copy_from_slice(&[255, 255, 255, 255]);
    }
    for y in 0..modules {
        for x in 0..modules {
            let idx = (y * modules + x) as usize;
            if colors[idx] == qrcode::Color::Dark {
                let px0 = (x + quiet) * scale;
                let py0 = (y + quiet) * scale;
                for dy in 0..scale {
                    let row = (py0 + dy) as usize * size as usize;
                    for dx in 0..scale {
                        let off = (row + (px0 + dx) as usize) * 4;
                        buf[off] = 0;
                        buf[off + 1] = 0;
                        buf[off + 2] = 0;
                        buf[off + 3] = 255;
                    }
                }
            }
        }
    }
    Ok((size, buf))
}

/// Convenience: QR payload for a freshly started session.
pub fn receiving_text(sid: u32, next: u32, total: u32) -> String {
    QrState::Receiving {
        sid,
        next,
        total,
        ok: true,
    }
    .text()
}

/// Default chunk size constant re-exported for the UI defaults.
pub fn default_chunk() -> usize {
    DEFAULT_CHUNK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_roundtrip() {
        assert_eq!(QrState::parse("init"), Some(QrState::Init));
        assert_eq!(QrState::parse(" INIT "), Some(QrState::Init));
        assert_eq!(QrState::Init.text(), "init");
    }

    #[test]
    fn receiving_roundtrip() {
        let s = QrState::Receiving {
            sid: 0x1a2b,
            next: 17,
            total: 4096,
            ok: true,
        };
        let t = s.text();
        assert_eq!(t, "receving|00001a2b|17|4096|ok");
        assert_eq!(QrState::parse(&t), Some(s));
    }

    #[test]
    fn tolerates_typo_spelling() {
        let s = QrState::Receiving {
            sid: 1,
            next: 0,
            total: 2,
            ok: false,
        };
        assert_eq!(QrState::parse("receiving|00000001|0|2|err"), Some(s));
    }

    #[test]
    fn qr_renders() {
        let (size, rgba) = render_qr("init", 420).unwrap();
        assert!(size > 100);
        assert_eq!(rgba.len(), (size * size * 4) as usize);
    }
}
