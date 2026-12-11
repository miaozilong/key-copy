//! Shared receiver state: the worker thread writes it, the GUI reads it.

use std::collections::VecDeque;
use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::time::Instant;

use keycopy_core::qrtext::QrState;
use keycopy_core::stats::SpeedMeter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Receiving,
    Done,
    Failed,
}

impl Phase {
    pub fn label(&self) -> &'static str {
        match self {
            Phase::Idle => "等待发送端",
            Phase::Receiving => "正在接收",
            Phase::Done => "接收完成",
            Phase::Failed => "接收失败",
        }
    }
}

pub struct Session {
    pub sid: u32,
    pub name: String,
    pub safe_name: String,
    pub total_bytes: u64,
    pub chunk_size: u32,
    pub chunk_count: u32,
    pub file_crc: u32,
    pub next_idx: u32,
    pub received_bytes: u64,
    pub part_path: PathBuf,
    pub final_path: PathBuf,
}

pub struct ReceiverState {
    pub phase: Phase,
    pub session: Option<Session>,
    pub started: Option<Instant>,
    pub last_frame: Option<Instant>,
    pub frames_ok: u64,
    pub frames_bad: u64,
    pub chars_in: u64,
    pub chars_ignored: u64,
    pub source: String,
    pub dup: u64,
    pub gap: u64,
    pub oversize: u64,
    pub qr_serial: u64,
    pub message: String,
    pub log: VecDeque<String>,
    pub meter: SpeedMeter,
    pub hasher: crc32fast::Hasher,
    pub file: Option<BufWriter<File>>,
    pub saved_path: Option<PathBuf>,
    pub computed_crc: Option<u32>,
    pub hook_ok: bool,
    pub save_dir: PathBuf,
}

impl ReceiverState {
    pub fn new(save_dir: PathBuf) -> Self {
        let mut log = VecDeque::new();
        log.push_back(format!("保存目录: {}", save_dir.display()));
        Self {
            phase: Phase::Idle,
            session: None,
            started: None,
            last_frame: None,
            frames_ok: 0,
            frames_bad: 0,
            chars_in: 0,
            chars_ignored: 0,
            source: "未确定".to_string(),
            dup: 0,
            gap: 0,
            oversize: 0,
            qr_serial: 0,
            message: "等待发送端连接（二维码: init）".to_string(),
            log,
            meter: SpeedMeter::default(),
            hasher: crc32fast::Hasher::new(),
            file: None,
            saved_path: None,
            computed_crc: None,
            hook_ok: false,
            save_dir,
        }
    }

    pub fn qr_state(&self) -> QrState {
        match (self.phase, &self.session) {
            (Phase::Receiving, Some(s)) => QrState::Receiving {
                sid: s.sid,
                next: s.next_idx,
                total: s.chunk_count,
                ok: true,
            },
            (Phase::Done, Some(s)) => QrState::Done {
                sid: s.sid,
                total: s.chunk_count,
                ok: true,
            },
            (Phase::Failed, Some(s)) => QrState::Done {
                sid: s.sid,
                total: s.chunk_count,
                ok: false,
            },
            _ => QrState::Init,
        }
    }

    pub fn log_line(&mut self, line: impl Into<String>) {
        let line = line.into();
        keycopy_core::log::write(&line);
        self.log.push_back(line);
        while self.log.len() > 200 {
            self.log.pop_front();
        }
    }

    pub fn progress(&self) -> f32 {
        match &self.session {
            Some(s) if s.total_bytes > 0 => (s.received_bytes as f64 / s.total_bytes as f64) as f32,
            _ => 0.0,
        }
    }

    pub fn elapsed_secs(&self) -> f64 {
        self.started
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0)
    }

    pub fn eta_secs(&self) -> Option<f64> {
        let s = self.session.as_ref()?;
        let bps = self.meter.bytes_per_second();
        if bps <= 1.0 {
            return None;
        }
        Some((s.total_bytes.saturating_sub(s.received_bytes)) as f64 / bps)
    }

    pub fn reset(&mut self) {
        if let Some(file) = self.file.take() {
            drop(file);
        }
        if let Some(s) = &self.session {
            if self.phase != Phase::Done {
                let _ = std::fs::remove_file(&s.part_path);
            }
        }
        self.phase = Phase::Idle;
        self.session = None;
        self.started = None;
        self.last_frame = None;
        self.frames_ok = 0;
        self.frames_bad = 0;
        self.chars_in = 0;
        self.chars_ignored = 0;
        self.dup = 0;
        self.gap = 0;
        self.oversize = 0;
        self.qr_serial += 1;
        self.meter.reset();
        self.hasher = crc32fast::Hasher::new();
        self.saved_path = None;
        self.computed_crc = None;
        self.message = "等待发送端连接（二维码: init）".to_string();
        self.log_line("已重置，二维码回到 init");
    }
}

/// Strip anything dangerous from a received file name.
pub fn sanitize_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let mut out = String::new();
    for c in base.chars() {
        if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '/' | '\\') {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    let trimmed = out.trim_matches(['.', ' ']).to_string();
    let mut s = if trimmed.is_empty() {
        "received.bin".to_string()
    } else {
        trimmed
    };
    if s.chars().count() > 120 {
        s = s.chars().take(120).collect();
    }
    s
}

/// Pick a free file name so an existing file is never silently overwritten.
pub fn unique_path(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let p = std::path::Path::new(name);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "received".into());
    let ext = p.extension().map(|s| s.to_string_lossy().to_string());
    for i in 1..10_000 {
        let candidate = match &ext {
            Some(e) => dir.join(format!("{stem} ({i}).{e}")),
            None => dir.join(format!("{stem} ({i})")),
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}", std::process::id()))
}
