//! Head-less end-to-end self test.
//!
//! Usage:
//!   selftest.exe <file-to-send> [interval-ms] [receiver window title substring]
//!
//! It locates the receiver QR code on screen, focuses the receiver window,
//! types hello + every data block + end using SendInput, then watches the QR
//! code until it reports `done` and verifies the received file's CRC32.

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use keycopy_core::inject::{self, InjectMode, SendOutcome};
use keycopy_core::proto::{chunk_count_for, Frame, DEFAULT_CHUNK};
use keycopy_core::qrtext::QrState;
use keycopy_core::{screen, sys};

fn main() {
    let mut args = std::env::args().skip(1);
    let path = match args.next() {
        Some(p) => std::path::PathBuf::from(p),
        None => {
            eprintln!("用法: selftest <文件> [每字符间隔ms] [接收端窗口标题片段]");
            std::process::exit(2);
        }
    };
    let interval_ms: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(1);
    let needle = args
        .next()
        .unwrap_or_else(|| "key-copy 接收端".to_string());

    sys::set_dpi_aware();

    let bytes = std::fs::read(&path).expect("读取文件");
    let crc = crc32fast::hash(&bytes);
    let chunk_count = chunk_count_for(bytes.len() as u64, DEFAULT_CHUNK);
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap();

    println!(
        "文件 {name}: {} 字节, {} 块, CRC32 {crc:08x}",
        bytes.len(),
        chunk_count
    );

    // 1. QR must be visible
    let mut qr = None;
    for attempt in 1..=20 {
        match screen::locate_status_qr() {
            Some((text, rect)) => {
                println!("第 {attempt} 次定位到二维码 {text} @ {rect:?}");
                qr = Some((text, rect));
                break;
            }
            None => std::thread::sleep(Duration::from_millis(300)),
        }
    }
    let Some((text, rect)) = qr else {
        eprintln!("找不到二维码，请先打开接收端");
        std::process::exit(1);
    };
    let state = QrState::parse(&text).expect("二维码内容无法解析");
    match state {
        QrState::Init | QrState::Done { .. } => {}
        other => {
            eprintln!("接收端不在可接收状态: {other:?}，请先点重置");
            std::process::exit(1);
        }
    }

    // 2. focus the receiver window so the keystrokes land there
    match sys::focus_window_by_title(&needle) {
        Some((hwnd, title)) => println!("已聚焦窗口 {title:?} (hwnd={hwnd:?})"),
        None => {
            eprintln!("找不到标题包含 {needle:?} 的窗口");
            std::process::exit(1);
        }
    }
    std::thread::sleep(Duration::from_millis(300));

    let sid: u32 = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32)
        & 0x7fff_ffff
        | 1;
    let stop = AtomicBool::new(false);
    let interval = Duration::from_millis(interval_ms);

    let mut type_frame = |frame: &str| {
        let start = Instant::now();
        match inject::send_text(frame, InjectMode::VirtualKey, interval, &stop, |_| {}) {
            Ok(SendOutcome::Completed) => {
                println!(
                    "  注入 {} 字符 ({} ms)",
                    frame.len(),
                    start.elapsed().as_millis()
                );
            }
            Ok(SendOutcome::Stopped) => println!("  注入被中断"),
            Err(e) => {
                eprintln!("  注入失败: {e}");
                std::process::exit(1);
            }
        }
    };

    println!("发送 hello (sid {sid:08x})");
    type_frame(
        &Frame::Hello {
            sid,
            total_bytes: bytes.len() as u64,
            chunk_size: DEFAULT_CHUNK as u16,
            chunk_count,
            file_crc: crc,
            name: name.clone(),
        }
        .encode(),
    );

    for idx in 0..chunk_count {
        let off = idx as usize * DEFAULT_CHUNK;
        let end = (off + DEFAULT_CHUNK).min(bytes.len());
        println!("发送块 {idx}/{}", chunk_count);
        type_frame(
            &Frame::Data {
                sid,
                index: idx,
                chunk_count,
                data: bytes[off..end].to_vec(),
            }
            .encode(),
        );
    }
    println!("发送 end");
    type_frame(
        &Frame::End {
            sid,
            chunk_count,
            file_crc: crc,
        }
        .encode(),
    );

    // 3. wait for the receiver to report done
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(cap) = screen::capture_rect(rect.0, rect.1, rect.2, rect.3) {
            let luma = cap.luma();
            if let Some(text) = screen::decode_qr_luma(cap.w as usize, cap.h as usize, &luma) {
                match QrState::parse(&text) {
                    Some(QrState::Done { sid: s, ok, .. }) if s == sid => {
                        println!("接收端完成: {text} (ok={ok})");
                        break;
                    }
                    _ => println!("  二维码: {text}"),
                }
            }
        }
        if Instant::now() > deadline {
            eprintln!("等待 done 二维码超时");
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
    }

    // 4. verify the received file (receiver writes next to its own exe)
    let recv_dir = std::path::Path::new("target").join("release").join("received");
    let candidate = recv_dir.join(&name);
    if candidate.exists() {
        let data = std::fs::read(&candidate).unwrap();
        let got = crc32fast::hash(&data);
        println!(
            "收到文件 {}: {} 字节, CRC32 {got:08x} {}",
            candidate.display(),
            data.len(),
            if got == crc && data.len() == bytes.len() {
                "✔ 完全一致"
            } else {
                "✘ 不一致"
            }
        );
    } else {
        println!("未找到 {}", candidate.display());
    }
}
