//! Sender worker: reads the QR code, injects the frames, retries on timeout.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keycopy_core::inject::{self, SendOutcome};
use keycopy_core::proto::{chunk_count_for, Frame, DEFAULT_CHUNK};
use keycopy_core::qrtext::QrState;
use keycopy_core::screen;
use keycopy_core::sys;

use crate::state::{Params, Phase, SenderState};

enum Wait {
    Ok,
    Stopped,
    Timeout,
}

pub fn spawn(state: Arc<Mutex<SenderState>>) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("tx-worker".into())
        .spawn(move || loop {
            let locate = {
                let mut st = state.lock().unwrap();
                std::mem::replace(&mut st.locate_req, false)
            };
            if locate {
                do_locate(&state);
            }

            let start = {
                let mut st = state.lock().unwrap();
                st.start_req.take()
            };
            if let Some(path) = start {
                run_transfer(state.clone(), path);
                continue;
            }

            let idle = !state.lock().unwrap().busy();
            if idle {
                poll_qr(&state);
            }
            std::thread::sleep(Duration::from_millis(250));
        })
        .expect("spawn tx-worker")
}

fn set_phase(st: &mut SenderState, phase: Phase, msg: impl Into<String>) {
    st.phase = phase;
    st.message = msg.into();
}

fn do_locate(state: &Arc<Mutex<SenderState>>) -> bool {
    let found = screen::locate_status_qr();
    let mut st = state.lock().unwrap();
    match found {
        Some((text, rect)) => {
            st.region = Some(rect);
            st.qr_text = text.clone();
            st.qr_at = Some(Instant::now());
            st.qr_misses = 0;
            st.log_line(format!(
                "已定位二维码: 区域 x={} y={} w={} h={} 内容={}",
                rect.0, rect.1, rect.2, rect.3, text
            ));
            true
        }
        None => {
            st.log_line(
                "自动定位失败: 屏幕上没有找到 init / receving 二维码（请确认接收端窗口可见）",
            );
            false
        }
    }
}

/// Capture the QR region and decode it.
fn poll_qr(state: &Arc<Mutex<SenderState>>) -> Option<QrState> {
    let region = { state.lock().unwrap().region };
    let region = match region {
        Some(r) => r,
        None => {
            if !do_locate(state) {
                return None;
            }
            state.lock().unwrap().region?
        }
    };
    let cap = match screen::capture_rect(region.0, region.1, region.2, region.3) {
        Ok(c) => c,
        Err(e) => {
            let mut st = state.lock().unwrap();
            st.log_line(format!("截屏失败: {e}"));
            st.region = None;
            return None;
        }
    };
    let luma = cap.luma();
    let decoded = screen::decode_qr_luma(cap.w as usize, cap.h as usize, &luma);
    let mut st = state.lock().unwrap();
    match decoded {
        Some(text) => {
            st.qr_misses = 0;
            let parsed = QrState::parse(&text);
            st.qr_text = text;
            st.qr_at = Some(Instant::now());
            parsed
        }
        None => {
            st.qr_misses += 1;
            if st.qr_misses >= 12 {
                st.qr_misses = 0;
                st.region = None;
                st.log_line("二维码连续识别失败，下一轮重新定位区域");
            }
            None
        }
    }
}

fn focus_ok(params: &Params) -> Result<(), String> {
    if sys::foreground_is_self() {
        return Err("当前焦点在本程序".into());
    }
    let filter = params.window_filter.trim();
    if !filter.is_empty() {
        let title = sys::foreground_title();
        if !title.to_lowercase().contains(&filter.to_lowercase()) {
            return Err(format!("当前前台窗口「{title}」"));
        }
    }
    Ok(())
}

fn gen_sid() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1);
    let mut h = nanos ^ ((std::process::id() as u64) << 32);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    let sid = (h as u32) & 0x7fff_ffff;
    if sid == 0 {
        0x00c0_ffee
    } else {
        sid
    }
}

fn send_frame(
    state: &Arc<Mutex<SenderState>>,
    frame: &str,
    params: &Params,
    stop: &AtomicBool,
) -> Result<bool, String> {
    let interval = Duration::from_millis(params.interval_ms as u64);
    match inject::send_text(frame, params.inject, interval, stop, |_| {}) {
        Ok(SendOutcome::Completed) => {
            let mut st = state.lock().unwrap();
            st.chars_sent += frame.chars().count() as u64;
            Ok(true)
        }
        Ok(SendOutcome::Stopped) => Ok(false),
        Err(e) => Err(e),
    }
}

fn wait_ack<F>(
    state: &Arc<Mutex<SenderState>>,
    stop: &AtomicBool,
    timeout: Duration,
    mut pred: F,
) -> Wait
where
    F: FnMut(&QrState) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Wait::Stopped;
        }
        if let Some(qs) = poll_qr(state) {
            if pred(&qs) {
                return Wait::Ok;
            }
        }
        if Instant::now() >= deadline {
            return Wait::Timeout;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn fail(state: &Arc<Mutex<SenderState>>, msg: String) {
    let mut st = state.lock().unwrap();
    st.phase = Phase::Failed;
    st.message = msg.clone();
    st.countdown = None;
    st.log_line(format!("失败: {msg}"));
}

fn stopped(state: &Arc<Mutex<SenderState>>) {
    let mut st = state.lock().unwrap();
    st.phase = Phase::Stopped;
    st.message = format!("已停止（已确认 {}/{} 块）", st.acked, st.chunk_count);
    st.countdown = None;
    let msg = st.message.clone();
    st.log_line(msg);
}

fn run_transfer(state: Arc<Mutex<SenderState>>, path: PathBuf) {
    let params = { state.lock().unwrap().params.clone() };
    let stop = { state.lock().unwrap().stop.clone() };
    stop.store(false, Ordering::SeqCst);

    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            fail(&state, format!("读取文件失败 {}: {e}", path.display()));
            return;
        }
    };
    let file_crc = crc32fast::hash(&bytes);
    let chunk_size = DEFAULT_CHUNK;
    let chunk_count = chunk_count_for(bytes.len() as u64, chunk_size);
    let sid = gen_sid();
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "data.bin".to_string());

    let started = Instant::now();
    {
        let mut st = state.lock().unwrap();
        st.file = Some(path.clone());
        st.file_size = bytes.len() as u64;
        st.file_crc = file_crc;
        st.chunk_size = chunk_size as u32;
        st.chunk_count = chunk_count;
        st.sid = sid;
        st.cur_idx = 0;
        st.acked = 0;
        st.sent_chunks = 0;
        st.retransmits = 0;
        st.chars_sent = 0;
        st.started = Some(started);
        st.meter.reset();
        st.meter.sample(0);
        st.phase = Phase::CountingDown;
        st.countdown = Some(params.start_delay_s);
        st.message = format!(
            "{name} · {} 字节 · {chunk_count} 块 · 会话 {sid:08x}",
            bytes.len()
        );
        let msg = format!(
            "开始发送: {name} ({} B, {chunk_count} 块, 块大小 {chunk_size} B, sid {sid:08x})",
            bytes.len()
        );
        st.log_line(msg);
    }

    // 1. grace period so the user can click into the remote desktop window
    for i in (1..=params.start_delay_s).rev() {
        {
            let mut st = state.lock().unwrap();
            st.countdown = Some(i);
            st.message = format!("{i} 秒后开始注入，请把远端桌面窗口切到最前");
        }
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            if stop.load(Ordering::SeqCst) {
                stopped(&state);
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    {
        let mut st = state.lock().unwrap();
        st.countdown = None;
    }

    // 2. focus the window that shows the QR code, always when auto_activate
    if params.auto_activate {
        let region = { state.lock().unwrap().region };
        if let Some((x, y, w, h)) = region {
            match sys::activate_window_at(x + w / 2, y + h / 2) {
                Some(title) => {
                    let mut st = state.lock().unwrap();
                    st.log_line(format!("已激活二维码所在窗口: {title}"));
                }
                None => {
                    let mut st = state.lock().unwrap();
                    st.log_line("自动激活窗口失败，将等待手工切换焦点");
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    // 3. make sure the keystrokes really go to that window
    if let Err(e) = focus_ok(&params) {
        {
            let mut st = state.lock().unwrap();
            let msg = format!("当前焦点不对（{e}），准备自动激活二维码所在窗口");
            st.log_line(msg);
        }
        let wait_until = Instant::now() + Duration::from_secs(90);
        let mut last_try = Instant::now() - Duration::from_secs(30);
        let mut tried = false;
        while focus_ok(&params).is_err() {
            if stop.load(Ordering::SeqCst) {
                stopped(&state);
                return;
            }
            if params.auto_activate && last_try.elapsed() > Duration::from_secs(2) {
                last_try = Instant::now();
                let region = { state.lock().unwrap().region };
                let mut ok = false;
                if let Some((x, y, w, h)) = region {
                    if let Some(title) = sys::activate_window_at(x + w / 2, y + h / 2) {
                        ok = true;
                        if !tried {
                            let mut st = state.lock().unwrap();
                            st.log_line(format!("已自动激活二维码所在窗口: {title}"));
                        }
                    }
                }
                if !ok && !tried {
                    let mut st = state.lock().unwrap();
                    st.log_line("自动激活失败：请手动点一下显示二维码的窗口");
                }
                tried = true;
            }
            if Instant::now() > wait_until {
                fail(
                    &state,
                    "焦点一直不显示二维码的窗口上，已取消（避免把按键打到别处）".into(),
                );
                return;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    // 3. wait for the receiver to show "init" (or a finished session)
    {
        let mut st = state.lock().unwrap();
        set_phase(&mut st, Phase::WaitingInit, "等待接收端显示 init 二维码…");
        st.log_line("等待 init 二维码");
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut saw_busy = false;
    loop {
        if stop.load(Ordering::SeqCst) {
            stopped(&state);
            return;
        }
        match poll_qr(&state) {
            Some(QrState::Init) => {
                let mut st = state.lock().unwrap();
                st.log_line("检测到 init 二维码，开始握手");
                break;
            }
            Some(QrState::Done { sid: s, .. }) if s != sid => {
                let mut st = state.lock().unwrap();
                st.log_line(format!("检测到完成状态的二维码 (sid {s:08x})，开始新传输"));
                break;
            }
            Some(QrState::Receiving { sid: s, .. }) if s != sid => {
                if !saw_busy {
                    saw_busy = true;
                    let mut st = state.lock().unwrap();
                    st.log_line(format!("接收端正忙 (会话 {s:08x})，等待其显示 init"));
                }
            }
            _ => {}
        }
        if Instant::now() > deadline {
            fail(
                &state,
                if saw_busy {
                    "接收端一直处于接收状态：请先在接收端点“重置”，再重新发送".into()
                } else {
                    "等待 init 二维码超时：请确认接收端窗口可见、二维码区域未被遮挡".into()
                },
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    // 4. hello
    let hello = Frame::Hello {
        sid,
        total_bytes: bytes.len() as u64,
        chunk_size: chunk_size as u16,
        chunk_count,
        file_crc,
        name: name.clone(),
    }
    .encode();
    {
        let mut st = state.lock().unwrap();
        set_phase(&mut st, Phase::Handshake, "发送文件信息…");
    }
    let mut attempts = 0u32;
    loop {
        match send_frame(&state, &hello, &params, &stop) {
            Ok(true) => {}
            Ok(false) => {
                stopped(&state);
                return;
            }
            Err(e) => {
                fail(&state, format!("注入失败: {e}"));
                return;
            }
        }
        attempts += 1;
        match wait_ack(
            &state,
            &stop,
            Duration::from_millis(params.retry_ms as u64 * 4),
            |qs| matches!(qs, QrState::Receiving { sid: s, .. } if *s == sid),
        ) {
            Wait::Ok => break,
            Wait::Stopped => {
                stopped(&state);
                return;
            }
            Wait::Timeout => {
                if params.max_retries > 0 && attempts >= params.max_retries {
                    fail(&state, "文件信息握手失败：接收端没有响应".into());
                    return;
                }
                let mut st = state.lock().unwrap();
                let msg = format!("文件信息未被确认，第 {attempts} 次重发 hello");
                st.log_line(msg);
            }
        }
    }

    // 5. data blocks
    {
        let mut st = state.lock().unwrap();
        set_phase(
            &mut st,
            Phase::Sending,
            format!("发送中 0/{chunk_count} 块"),
        );
        st.log_line(format!("握手成功，开始发送 {chunk_count} 块数据"));
    }
    for idx in 0..chunk_count {
        if stop.load(Ordering::SeqCst) {
            stopped(&state);
            return;
        }
        let off = idx as usize * chunk_size;
        let end = (off + chunk_size).min(bytes.len());
        let frame = Frame::Data {
            sid,
            index: idx,
            chunk_count,
            data: bytes[off..end].to_vec(),
        }
        .encode();

        let mut tries = 0u32;
        loop {
            if stop.load(Ordering::SeqCst) {
                stopped(&state);
                return;
            }
            // never type into our own GUI
            while focus_ok(&params).is_err() {
                if stop.load(Ordering::SeqCst) {
                    stopped(&state);
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            if tries > 0 {
                let mut st = state.lock().unwrap();
                st.retransmits += 1;
                st.log_line(format!("第 {idx} 块第 {tries} 次重发"));
            }
            match send_frame(&state, &frame, &params, &stop) {
                Ok(true) => {}
                Ok(false) => {
                    stopped(&state);
                    return;
                }
                Err(e) => {
                    fail(&state, format!("注入失败 (块 {idx}): {e}"));
                    return;
                }
            }
            tries += 1;
            {
                let mut st = state.lock().unwrap();
                st.cur_idx = idx;
                st.sent_chunks += 1;
                st.message = format!("正在发送第 {idx}/{chunk_count} 块，等待确认…");
            }
            let acked = wait_ack(
                &state,
                &stop,
                Duration::from_millis(params.retry_ms as u64),
                |qs| match qs {
                    QrState::Receiving {
                        sid: s,
                        next,
                        ok: true,
                        ..
                    } => *s == sid && (*next as u64) > idx as u64,
                    QrState::Done { sid: s, .. } => *s == sid,
                    QrState::Init => false,
                    _ => false,
                },
            );
            match acked {
                Wait::Ok => break,
                Wait::Stopped => {
                    stopped(&state);
                    return;
                }
                Wait::Timeout => {
                    if params.max_retries > 0 && tries >= params.max_retries {
                        fail(
                            &state,
                            format!("第 {idx} 块重发 {tries} 次仍未确认，已停止"),
                        );
                        return;
                    }
                }
            }
        }
        {
            let mut st = state.lock().unwrap();
            st.acked = idx + 1;
            st.cur_idx = idx + 1;
            let done_bytes = st.acked as u64 * chunk_size as u64;
            st.meter.sample(done_bytes);
            st.message = format!("已确认 {}/{chunk_count} 块", st.acked);
        }
    }

    // 6. end frame
    {
        let mut st = state.lock().unwrap();
        set_phase(&mut st, Phase::Finishing, "发送结束帧…");
    }
    let end_frame = Frame::End {
        sid,
        chunk_count,
        file_crc,
    }
    .encode();
    let mut end_tries = 0u32;
    loop {
        if stop.load(Ordering::SeqCst) {
            stopped(&state);
            return;
        }
        match send_frame(&state, &end_frame, &params, &stop) {
            Ok(true) => {}
            Ok(false) => {
                stopped(&state);
                return;
            }
            Err(e) => {
                fail(&state, format!("发送结束帧失败: {e}"));
                return;
            }
        }
        end_tries += 1;
        match wait_ack(
            &state,
            &stop,
            Duration::from_millis(params.retry_ms as u64 * 3),
            |qs| matches!(qs, QrState::Done { sid: s, .. } if *s == sid),
        ) {
            Wait::Ok => break,
            Wait::Stopped => {
                stopped(&state);
                return;
            }
            Wait::Timeout => {
                if params.max_retries > 0 && end_tries >= params.max_retries {
                    fail(&state, "接收端未确认结束帧".into());
                    return;
                }
            }
        }
    }

    {
        let mut st = state.lock().unwrap();
        st.phase = Phase::Done;
        let elapsed = st.elapsed_secs();
        let bps = if elapsed > 0.0 {
            st.file_size as f64 / elapsed
        } else {
            0.0
        };
        st.message = format!(
            "发送完成: {name} · {} 字节 · {} 块 · {:.1} 秒 · {}/s",
            bytes.len(),
            chunk_count,
            elapsed,
            keycopy_core::stats::human_bytes(bps as u64)
        );
        let msg = st.message.clone();
        st.log_line(msg);
    }
}
