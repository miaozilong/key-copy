//! Screen capture (GDI BitBlt) plus QR decoding (rqrr).
//!
//! The sender only needs a small region of its own screen - the part of the
//! remote desktop window that shows the receiver's QR code - so capturing is
//! cheap and can run several times per second.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};

#[derive(Clone, Debug)]
pub struct Captured {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// tightly packed RGBA, top-down
    pub rgba: Vec<u8>,
}

impl Captured {
    /// QR decoders want luma; simple integer approximation of Rec.601.
    pub fn luma(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity((self.w * self.h) as usize);
        for px in self.rgba.chunks_exact(4) {
            let v = (px[0] as u32 * 299 + px[1] as u32 * 587 + px[2] as u32 * 114) / 1000;
            out.push(v.min(255) as u8);
        }
        out
    }
}

/// Capture a rectangle of the virtual desktop.
pub fn capture_rect(x: i32, y: i32, w: i32, h: i32) -> Result<Captured, String> {
    if w <= 0 || h <= 0 || w > 20000 || h > 20000 {
        return Err(format!("invalid capture size {w}x{h}"));
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("GetDC failed".into());
        }
        let mem = CreateCompatibleDC(Some(screen));
        if mem.is_invalid() {
            return Err("CreateCompatibleDC failed".into());
        }
        let bmp = CreateCompatibleBitmap(screen, w, h);
        if bmp.is_invalid() {
            return Err("CreateCompatibleBitmap failed".into());
        }
        let old = SelectObject(mem, HGDIOBJ(bmp.0));
        let blt = BitBlt(mem, 0, 0, w, h, Some(screen), x, y, SRCCOPY);
        let mut rgba = Vec::new();
        if blt.is_ok() {
            let mut info = BITMAPINFO::default();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut buf = vec![0u8; (w * h * 4) as usize];
            let lines = GetDIBits(
                mem,
                bmp,
                0,
                h as u32,
                Some(buf.as_mut_ptr() as *mut _),
                &mut info,
                DIB_RGB_COLORS,
            );
            if lines == 0 {
                cleanup(mem, old, bmp, screen);
                return Err("GetDIBits failed".into());
            }
            // BGRA -> RGBA
            rgba = buf;
            for px in rgba.chunks_exact_mut(4) {
                px.swap(0, 2);
                px[3] = 255;
            }
        }
        cleanup(mem, old, bmp, screen);
        if blt.is_err() {
            return Err("BitBlt failed".into());
        }
        Ok(Captured { x, y, w, h, rgba })
    }
}

unsafe fn cleanup(
    mem: windows::Win32::Graphics::Gdi::HDC,
    old: HGDIOBJ,
    bmp: windows::Win32::Graphics::Gdi::HBITMAP,
    screen: windows::Win32::Graphics::Gdi::HDC,
) {
    SelectObject(mem, old);
    let _ = DeleteObject(HGDIOBJ(bmp.0));
    let _ = DeleteDC(mem);
    windows::Win32::Graphics::Gdi::ReleaseDC(None, screen);
}

/// Decode the first QR code found in a luma buffer.
pub fn decode_qr_luma(w: usize, h: usize, luma: &[u8]) -> Option<String> {
    if w == 0 || h == 0 || luma.len() < w * h {
        return None;
    }
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| luma[y * w + x]);
    let grids = prepared.detect_grids();
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            let t = content.trim().to_string();
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

/// Decode every QR code in a luma buffer together with its bounding box.
pub fn decode_qr_luma_all(w: usize, h: usize, luma: &[u8]) -> Vec<(String, (i32, i32, i32, i32))> {
    let mut out = Vec::new();
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| luma[y * w + x]);
    for grid in prepared.detect_grids() {
        if let Ok((_meta, content)) = grid.decode() {
            let bounds = grid.bounds;
            let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
            for p in bounds.iter() {
                x0 = x0.min(p.x);
                y0 = y0.min(p.y);
                x1 = x1.max(p.x);
                y1 = y1.max(p.y);
            }
            out.push((
                content.trim().to_string(),
                (x0, y0, (x1 - x0).max(1), (y1 - y0).max(1)),
            ));
        }
    }
    out
}

/// Find the QR code that looks like a key-copy status code anywhere on screen.
/// Returns the payload and its padded bounding box.
pub fn locate_status_qr() -> Option<(String, (i32, i32, i32, i32))> {
    let (w, h) = super::sys::screen_size();
    // capture at full size; GDI grabs "screen" coordinates of the primary monitor
    let cap = capture_rect(0, 0, w, h).ok()?;
    let luma = cap.luma();
    for (text, (x, y, bw, bh)) in decode_qr_luma_all(w as usize, h as usize, &luma) {
        if crate::qrtext::QrState::parse(&text).is_some() {
            let pad = 24;
            let x0 = (x - pad).max(0);
            let y0 = (y - pad).max(0);
            let x1 = (x + bw + pad).min(w);
            let y1 = (y + bh + pad).min(h);
            return Some((text, (x0, y0, (x1 - x0).max(32), (y1 - y0).max(32))));
        }
    }
    None
}

/// Window rectangle helper used for "capture that window" shortcuts.
pub fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut r).ok()? };
    Some(r)
}

#[allow(dead_code)]
pub fn client_rect(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { GetClientRect(hwnd, &mut r).ok()? };
    Some(r)
}
