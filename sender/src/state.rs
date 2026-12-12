//! Shared sender state.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use keycopy_core::inject::InjectMode;
use keycopy_core::stats::SpeedMeter;

#[derive(Clone, Debug)]
pub struct Params {
    /// delay between injected characters, milliseconds
    pub interval_ms: u32,
    /// grace period between pressing "send" and the first keystroke
    pub start_delay_s: u32,
    /// how long to wait for the QR code to advance before resending a block
    pub retry_ms: u32,
    /// 0 = retry forever
    pub max_retries: u32,
    pub inject: InjectMode,
    /// optional foreground window title filter (empty = disabled)
    pub window_filter: String,
    /// before typing, focus the window that shows the QR code
    pub auto_activate: bool,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            interval_ms: 2,
            start_delay_s: 3,
            retry_ms: 800,
            max_retries: 0,
            inject: InjectMode::VirtualKey,
            window_filter: String::new(),
            auto_activate: true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Idle,
    CountingDown,
    WaitingInit,
    Handshake,
    Sending,
    Finishing,
    Done,
    Stopped,
    Failed,
}

impl Phase {
    pub fn label(&self) -> &'static str {
        match self {
            Phase::Idle => "空闲",
            Phase::CountingDown => "准备中",
            Phase::WaitingInit => "等待 init 二维码",
            Phase::Handshake => "握手",
            Phase::Sending => "发送中",
            Phase::Finishing => "收尾",
            Phase::Done => "发送完成",
            Phase::Stopped => "已停止",
            Phase::Failed => "失败",
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Phase::CountingDown
                | Phase::WaitingInit
                | Phase::Handshake
                | Phase::Sending
                | Phase::Finishing
        )
    }
}

pub struct SenderState {
    pub phase: Phase,
    pub params: Params,
    pub file: Option<PathBuf>,
    pub file_size: u64,
    pub file_crc: u32,
    pub chunk_size: u32,
    pub chunk_count: u32,
    pub sid: u32,
    pub cur_idx: u32,
    pub acked: u32,
    pub sent_chunks: u64,
    pub retransmits: u64,
    pub chars_sent: u64,
    pub started: Option<Instant>,
    pub message: String,
    pub log: VecDeque<String>,
    pub qr_text: String,
    pub qr_at: Option<Instant>,
    pub region: Option<(i32, i32, i32, i32)>,
    pub meter: SpeedMeter,
    pub countdown: Option<u32>,
    pub stop: Arc<AtomicBool>,
    pub start_req: Option<PathBuf>,
    pub locate_req: bool,
    pub qr_misses: u32,
}

impl SenderState {
    pub fn new() -> Self {
        let mut log = VecDeque::new();
        log.push_back("就绪。请选择文件，确认二维码区域后点“发送”。".to_string());
        Self {
            phase: Phase::Idle,
            params: Params::default(),
            file: None,
            file_size: 0,
            file_crc: 0,
            chunk_size: keycopy_core::proto::DEFAULT_CHUNK as u32,
            chunk_count: 0,
            sid: 0,
            cur_idx: 0,
            acked: 0,
            sent_chunks: 0,
            retransmits: 0,
            chars_sent: 0,
            started: None,
            message: "等待选择文件".to_string(),
            log,
            qr_text: String::new(),
            qr_at: None,
            region: None,
            meter: SpeedMeter::default(),
            countdown: None,
            stop: Arc::new(AtomicBool::new(false)),
            start_req: None,
            locate_req: false,
            qr_misses: 0,
        }
    }

    pub fn busy(&self) -> bool {
        self.phase.is_busy()
    }

    pub fn request_stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let m = "已请求停止…".to_string();
        self.log_line(m);
    }

    pub fn log_line(&mut self, line: impl Into<String>) {
        let line = line.into();
        keycopy_core::log::write(&line);
        self.log.push_back(line);
        while self.log.len() > 300 {
            self.log.pop_front();
        }
    }

    pub fn progress(&self) -> f32 {
        if self.chunk_count == 0 {
            return 0.0;
        }
        self.acked as f32 / self.chunk_count as f32
    }

    pub fn elapsed_secs(&self) -> f64 {
        self.started
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0)
    }

    pub fn eta_secs(&self) -> Option<f64> {
        let bps = self.meter.bytes_per_second();
        if bps <= 1.0 {
            return None;
        }
        let total = self.chunk_count as f64 * self.chunk_size as f64;
        let done = self.acked as f64 * self.chunk_size as f64;
        Some((total - done).max(0.0) / bps)
    }
}
