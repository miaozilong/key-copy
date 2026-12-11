//! Receiver worker: turns the keystroke stream into a file.

use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keycopy_core::proto::{Frame, ParseError, StreamParser};
use keycopy_core::stats::human_bytes;

use crate::state::{sanitize_name, Phase, ReceiverState, Session};

/// Where a received character came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeySrc {
    /// global WH_KEYBOARD_LL hook
    Hook,
    /// egui window text events
    Window,
}

impl KeySrc {
    pub fn label(&self) -> &'static str {
        match self {
            KeySrc::Hook => "全局键盘钩子",
            KeySrc::Window => "窗口文字事件",
        }
    }
}

pub fn spawn(
    rx: Receiver<(char, KeySrc)>,
    state: Arc<Mutex<ReceiverState>>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("rx-worker".into())
        .spawn(move || {
            let mut parser = StreamParser::default();
            let mut chars_in: u64 = 0;
            let mut ignored: u64 = 0;
            let mut last_stats = (0u64, 0u64);
            let mut last_stats_at = Instant::now();
            let _ = (&mut last_stats, &mut last_stats_at);
            // Only one source may feed the parser, otherwise every character
            // would arrive twice. Stick to the first source that speaks and
            // switch only if it goes quiet for a while.
            let mut active: Option<KeySrc> = None;
            let mut last_active = Instant::now();
            loop {
                match rx.recv_timeout(Duration::from_millis(80)) {
                    Ok((ch, src)) => {
                        let use_it = match active {
                            None => {
                                active = Some(src);
                                let mut st = state.lock().unwrap();
                                st.source = src.label().to_string();
                                st.log_line(format!("按键输入源: {}", src.label()));
                                true
                            }
                            Some(a) if a == src => true,
                            Some(_) => {
                                if last_active.elapsed() > Duration::from_secs(2) {
                                    active = Some(src);
                                    let mut st = state.lock().unwrap();
                                    st.source = src.label().to_string();
                                    st.log_line(format!("切换按键输入源: {}", src.label()));
                                    true
                                } else {
                                    false
                                }
                            }
                        };
                        if !use_it {
                            ignored += 1;
                            state.lock().unwrap().chars_ignored = ignored;
                            continue;
                        }
                        last_active = Instant::now();
                        chars_in += 1;
                        if let Some(body) = parser.feed(ch) {
                            let mut st = state.lock().unwrap();
                            st.chars_in = chars_in;
                            handle_body(&mut st, &body);
                        } else if chars_in % 256 == 0 {
                            state.lock().unwrap().chars_in = chars_in;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        parser.tick();
                        let dropped = parser.dropped_oversize;
                        let mut st = state.lock().unwrap();
                        st.oversize = dropped;
                        st.chars_ignored = ignored;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .expect("spawn rx-worker")
}

fn handle_body(st: &mut ReceiverState, body: &str) {
    match Frame::decode(body) {
        Err(e) => {
            st.frames_bad += 1;
            let msg = match e {
                ParseError::BadCrc { want, got } => format!(
                    "丢弃非法帧: CRC 校验失败 (帧内 {want:08x} / 实算 {got:08x})，等发送端重发"
                ),
                other => format!("丢弃非法帧: {other}"),
            };
            st.log_line(msg);
        }
        Ok(frame) => match frame {
            Frame::Hello {
                sid,
                total_bytes,
                chunk_size,
                chunk_count,
                file_crc,
                name,
            } => on_hello(
                st,
                sid,
                total_bytes,
                chunk_size,
                chunk_count,
                file_crc,
                name,
            ),
            Frame::Data {
                sid,
                index,
                chunk_count,
                data,
            } => on_data(st, sid, index, chunk_count, data),
            Frame::End {
                sid,
                chunk_count,
                file_crc,
            } => on_end(st, sid, chunk_count, file_crc),
        },
    }
}

fn on_hello(
    st: &mut ReceiverState,
    sid: u32,
    total_bytes: u64,
    chunk_size: u16,
    chunk_count: u32,
    file_crc: u32,
    name: String,
) {
    if let Some(cur) = st.session.as_ref() {
        if cur.sid == sid {
            // repeated hello of the same session: just re-announce the state
            st.qr_serial += 1;
            st.last_frame = Some(Instant::now());
            return;
        }
        let idle = st
            .last_frame
            .map(|t| t.elapsed() > Duration::from_secs(8))
            .unwrap_or(true);
        if st.phase == Phase::Receiving && !idle {
            let msg = format!(
                "忽略新的 hello: 正在接收会话 {:08x}（如需中断请点“重置”）",
                cur.sid
            );
            st.log_line(msg);
            return;
        }
    }

    let dir = st.save_dir.clone();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        st.phase = Phase::Failed;
        st.message = format!("无法创建目录 {}: {e}", dir.display());
        let m = st.message.clone();
        st.log_line(m);
        return;
    }
    let (safe, part_path) = {
        let mut safe = sanitize_name(&name);
        // never overwrite a previously received file
        let existing = dir.join(&safe);
        if existing.exists() {
            let uniq = crate::state::unique_path(&dir, &safe);
            if let Some(n) = uniq.file_name() {
                safe = n.to_string_lossy().to_string();
            }
        }
        (safe.clone(), dir.join(format!("{safe}.part")))
    };
    let final_path = dir.join(&safe);
    let file = match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&part_path)
    {
        Ok(f) => BufWriter::with_capacity(1 << 20, f),
        Err(e) => {
            st.phase = Phase::Failed;
            st.message = format!("无法创建文件 {}: {e}", part_path.display());
            let m = st.message.clone();
            st.log_line(m);
            return;
        }
    };

    st.session = Some(Session {
        sid,
        name: name.clone(),
        safe_name: safe,
        total_bytes,
        chunk_size: chunk_size as u32,
        chunk_count,
        file_crc,
        next_idx: 0,
        received_bytes: 0,
        part_path,
        final_path,
    });
    st.phase = Phase::Receiving;
    st.file = Some(file);
    st.hasher = crc32fast::Hasher::new();
    st.started = Some(Instant::now());
    st.last_frame = Some(Instant::now());
    st.frames_ok += 1;
    st.qr_serial += 1;
    st.meter.reset();
    st.meter.sample(0);
    st.computed_crc = None;
    st.saved_path = None;
    st.message = "已收到文件信息，等待第 0 块数据…".to_string();
    let msg = format!(
        "新会话 {:08x}: {} ({}, {} 块 x {} 字节)",
        sid,
        name,
        human_bytes(total_bytes),
        chunk_count,
        chunk_size
    );
    st.log_line(msg);
}

fn on_data(st: &mut ReceiverState, sid: u32, index: u32, chunk_count: u32, data: Vec<u8>) {
    let (expect, next, total_chunks, csize) = match st.session.as_ref() {
        None => {
            st.gap += 1;
            return;
        }
        Some(s) => {
            if s.sid != sid || s.chunk_count != chunk_count {
                st.gap += 1;
                return;
            }
            if index >= s.chunk_count {
                st.gap += 1;
                return;
            }
            let remaining = s.total_bytes - index as u64 * s.chunk_size as u64;
            (
                remaining.min(s.chunk_size as u64) as usize,
                s.next_idx,
                s.chunk_count,
                s.chunk_size,
            )
        }
    };

    if index < next {
        st.dup += 1;
        return;
    }
    if index > next {
        st.gap += 1;
        let msg = format!("收到乱序块 {index}（期望 {next}），已丢弃");
        st.log_line(msg);
        return;
    }
    if data.len() != expect {
        st.frames_bad += 1;
        let msg = format!(
            "块 {index} 长度错误: {} / 期望 {expect}，已丢弃",
            data.len()
        );
        st.log_line(msg);
        return;
    }

    let write_res = match st.file.as_mut() {
        Some(file) => file.write_all(&data).map_err(|e| e.to_string()),
        None => Err("文件句柄丢失".to_string()),
    };
    if let Err(e) = write_res {
        st.phase = Phase::Failed;
        st.message = format!("写入失败: {e}");
        let m = st.message.clone();
        st.log_line(m);
        return;
    }

    st.hasher.update(&data);
    st.frames_ok += 1;
    st.last_frame = Some(Instant::now());

    let (received, total_bytes, done) = {
        let s = st.session.as_mut().unwrap();
        s.received_bytes += data.len() as u64;
        s.next_idx += 1;
        (s.received_bytes, s.total_bytes, s.next_idx >= s.chunk_count)
    };
    st.qr_serial += 1; // QR now announces the next expected block
    st.meter.sample(received);
    let _ = (csize, total_bytes);

    if done {
        finish(st);
    } else {
        let idx = st.session.as_ref().map(|s| s.next_idx).unwrap_or(0);
        st.message = format!("已接收 {idx}/{total_chunks} 块，等待第 {idx} 块");
    }
}

fn on_end(st: &mut ReceiverState, sid: u32, chunk_count: u32, file_crc: u32) {
    let matching = st
        .session
        .as_ref()
        .map(|s| s.sid == sid && s.chunk_count == chunk_count)
        .unwrap_or(false);
    if !matching {
        st.log_line("忽略结束帧: 会话不匹配");
        return;
    }
    if matches!(st.phase, Phase::Done | Phase::Failed) {
        st.qr_serial += 1;
        return;
    }
    let (next, total) = st
        .session
        .as_ref()
        .map(|s| (s.next_idx, s.chunk_count))
        .unwrap_or((0, 0));
    if next < total {
        let msg = format!("结束帧到达但只收到 {next}/{total} 块，继续等待");
        st.log_line(msg);
        return;
    }
    let hello_crc = st.session.as_ref().map(|s| s.file_crc).unwrap_or(0);
    if hello_crc != file_crc {
        st.log_line("警告: 结束帧携带的文件 CRC 与 hello 不一致");
    }
    finish(st);
}

fn finish(st: &mut ReceiverState) {
    if let Some(mut file) = st.file.take() {
        let _ = file.flush();
        drop(file);
    }
    let computed = st.hasher.clone().finalize();
    st.computed_crc = Some(computed);
    let (file_crc, part, final_path, total, received) = match st.session.as_ref() {
        Some(s) => (
            s.file_crc,
            s.part_path.clone(),
            s.final_path.clone(),
            s.total_bytes,
            s.received_bytes,
        ),
        None => return,
    };
    if received != total {
        st.phase = Phase::Failed;
        st.message = format!("字节数不符: {received} / {total}");
        let m = st.message.clone();
        st.log_line(m);
        st.qr_serial += 1;
        return;
    }
    if computed != file_crc {
        st.phase = Phase::Failed;
        st.message = "整文件 CRC32 校验失败，文件保留为 .part".to_string();
        let msg = format!("整文件 CRC32 校验失败: 计算 {computed:08x} / 期望 {file_crc:08x}");
        st.log_line(msg);
        st.qr_serial += 1;
        return;
    }
    match std::fs::rename(&part, &final_path) {
        Ok(_) => {
            st.saved_path = Some(final_path.clone());
            st.phase = Phase::Done;
            st.message = format!("接收完成: {}", final_path.display());
            let msg = format!(
                "接收完成 {} ({}) CRC32 {computed:08x}",
                final_path.display(),
                human_bytes(total)
            );
            st.log_line(msg);
        }
        Err(e) => {
            st.phase = Phase::Failed;
            st.message = format!("重命名失败: {e}");
            let m = st.message.clone();
            st.log_line(m);
        }
    }
    st.qr_serial += 1;
}
