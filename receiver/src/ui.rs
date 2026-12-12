//! Receiver GUI.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use keycopy_core::proto::DEFAULT_CHUNK;
use keycopy_core::qrtext;
use keycopy_core::stats::{human_bytes, human_duration, human_speed};

use crate::state::{Phase, ReceiverState};

pub fn install_cjk_font(ctx: &egui::Context) {
    let candidates = [
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\Deng.ttf",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\simsun.ttc",
    ];
    let mut fonts = egui::FontDefinitions::default();
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "cjk".to_owned(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "cjk".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("cjk".to_owned());
            break;
        }
    }
    ctx.set_fonts(fonts);
}

pub struct ReceiverApp {
    state: Arc<Mutex<ReceiverState>>,
    texture: Option<egui::TextureHandle>,
    qr_text_cache: String,
    qr_serial_cache: u64,
    last_repaint: Instant,
    key_tx: std::sync::mpsc::Sender<(char, crate::worker::KeySrc)>,
    egui_chars: u64,
}

impl ReceiverApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        state: Arc<Mutex<ReceiverState>>,
        key_tx: std::sync::mpsc::Sender<(char, crate::worker::KeySrc)>,
    ) -> Self {
        install_cjk_font(&cc.egui_ctx);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        Self {
            state,
            texture: None,
            qr_text_cache: String::new(),
            qr_serial_cache: u64::MAX,
            last_repaint: Instant::now(),
            key_tx,
            egui_chars: 0,
        }
    }

    fn refresh_qr(&mut self, ctx: &egui::Context, text: &str, serial: u64) {
        if self.qr_serial_cache == serial && self.qr_text_cache == text {
            return;
        }
        match qrtext::render_qr(text, 720) {
            Ok((size, rgba)) => {
                let image =
                    egui::ColorImage::from_rgba_unmultiplied([size as usize, size as usize], &rgba);
                self.texture = Some(ctx.load_texture(
                    format!("qr-{serial}"),
                    image,
                    egui::TextureOptions::NEAREST,
                ));
                self.qr_text_cache = text.to_string();
                self.qr_serial_cache = serial;
            }
            Err(e) => {
                keycopy_core::log::write(&format!("qr encode failed: {e}"));
            }
        }
    }
}

fn kv(ui: &mut egui::Ui, key: &str, value: impl Into<egui::WidgetText>) {
    ui.label(egui::RichText::new(key).weak().size(13.0));
    ui.label(value.into());
    ui.end_row();
}

impl eframe::App for ReceiverApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx_owned = ui.ctx().clone();
        let ctx = &ctx_owned;
        // Second input path: characters as egui sees them. The worker only
        // uses one source at a time, so feeding both cannot duplicate data.
        {
            let texts: Vec<String> = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Text(t) => Some(t.clone()),
                        _ => None,
                    })
                    .collect()
            });
            for text in texts {
                for c in text.chars() {
                    if c.is_ascii_alphanumeric() || c == '/' || c == ';' {
                        self.egui_chars += 1;
                        let _ = self.key_tx.send((c, crate::worker::KeySrc::Window));
                    }
                }
            }
        }

        let (phase, message, qr_text, qr_serial, hook_ok) = {
            let st = self.state.lock().unwrap();
            (
                st.phase,
                st.message.clone(),
                st.qr_state().text(),
                st.qr_serial,
                st.hook_ok,
            )
        };
        self.refresh_qr(ctx, &qr_text, qr_serial);

        // keep the UI alive so speeds / timers tick even without Qt-like events
        if self.last_repaint.elapsed().as_millis() > 150 {
            self.last_repaint = Instant::now();
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }

        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("key-copy 接收端").size(20.0).strong());
                ui.add_space(12.0);
                let (color, label) = match phase {
                    Phase::Idle => (egui::Color32::from_rgb(150, 150, 150), "等待发送端"),
                    Phase::Receiving => (egui::Color32::from_rgb(80, 190, 90), "接收中"),
                    Phase::Done => (egui::Color32::from_rgb(80, 150, 240), "已完成"),
                    Phase::Failed => (egui::Color32::from_rgb(230, 90, 90), "失败"),
                };
                ui.label(
                    egui::RichText::new(format!("● {label}"))
                        .color(color)
                        .size(15.0),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let hook = if hook_ok {
                        "键盘捕获: 已启用"
                    } else {
                        "键盘捕获: 未启用"
                    };
                    let (raw, chars) = keycopy_core::hook::stats();
                    ui.label(
                        egui::RichText::new(format!(
                            "{hook} (钩子 {raw}/{chars}, 窗口 {})",
                            self.egui_chars
                        ))
                        .size(12.0)
                        .color(if hook_ok {
                            egui::Color32::from_rgb(120, 200, 130)
                        } else {
                            egui::Color32::from_rgb(220, 110, 110)
                        }),
                    );
                });
            });
            ui.add_space(4.0);
        });

        egui::Panel::bottom("actions").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let can_reset = phase != Phase::Idle;
                if ui
                    .add_enabled(can_reset, egui::Button::new("重置 / 等待新文件"))
                    .on_hover_text("清空当前会话，二维码回到 init")
                    .clicked()
                {
                    self.state.lock().unwrap().reset();
                }
                if ui.button("打开保存目录").clicked() {
                    let dir = self.state.lock().unwrap().save_dir.clone();
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new("explorer").arg(&dir).spawn();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "协议: 1 块 = {} B · 开始位 '/' · 停止位 ';' · XOR32 + CRC32",
                            DEFAULT_CHUNK
                        ))
                        .size(11.0)
                        .weak(),
                    );
                });
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // ----- QR code -----
                    let qr_side = 300.0;
                    ui.vertical_centered(|ui| {
                        if let Some(tex) = &self.texture {
                            let sized = egui::load::SizedTexture::new(
                                tex.id(),
                                egui::vec2(qr_side, qr_side),
                            );
                            ui.add(egui::Image::new(sized));
                        }
                        ui.label(
                            egui::RichText::new(format!("二维码内容: {qr_text}"))
                                .monospace()
                                .size(12.0)
                                .color(egui::Color32::from_rgb(160, 200, 255)),
                        );
                    });
                    ui.add_space(6.0);
                    ui.separator();

                    let st = self.state.lock().unwrap();
                    // ----- summary line -----
                    ui.label(egui::RichText::new(&message).size(13.0));
                    ui.add_space(8.0);

                    let frac = st.progress();
                    let bar_text = match &st.session {
                        Some(s) => format!(
                            "{:.1}%  ({} / {})",
                            frac * 100.0,
                            human_bytes(s.received_bytes),
                            human_bytes(s.total_bytes)
                        ),
                        None => "0.0%".to_string(),
                    };
                    let bar_width = ui.available_width();
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .desired_width(bar_width)
                            .text(bar_text),
                    );
                    ui.add_space(10.0);

                    egui::Grid::new("info-grid")
                        .num_columns(2)
                        .spacing([18.0, 7.0])
                        .striped(true)
                        .show(ui, |ui| {
                            kv(ui, "状态", phase.label());
                            kv(
                                ui,
                                "会话 / 二维码块号",
                                format!(
                                    "sid={:08x}  blk={}",
                                    st.session.as_ref().map(|s| s.sid).unwrap_or(0),
                                    st.session.as_ref().map(|s| s.next_idx).unwrap_or(0)
                                ),
                            );
                            kv(
                                ui,
                                "文件名",
                                st.session
                                    .as_ref()
                                    .map(|s| s.name.clone())
                                    .unwrap_or_else(|| "--".into()),
                            );
                            kv(
                                ui,
                                "文件大小",
                                st.session
                                    .as_ref()
                                    .map(|s| {
                                        format!(
                                            "{} ({} 字节)",
                                            human_bytes(s.total_bytes),
                                            s.total_bytes
                                        )
                                    })
                                    .unwrap_or_else(|| "--".into()),
                            );
                            kv(
                                ui,
                                "块大小",
                                format!(
                                    "{} 字节",
                                    st.session
                                        .as_ref()
                                        .map(|s| s.chunk_size)
                                        .unwrap_or(DEFAULT_CHUNK as u32)
                                ),
                            );
                            kv(
                                ui,
                                "分块进度",
                                st.session
                                    .as_ref()
                                    .map(|s| format!("{} / {} 块", s.next_idx, s.chunk_count))
                                    .unwrap_or_else(|| "--".into()),
                            );
                            kv(
                                ui,
                                "已接收",
                                st.session
                                    .as_ref()
                                    .map(|s| {
                                        format!(
                                            "{} / {}",
                                            human_bytes(s.received_bytes),
                                            human_bytes(s.total_bytes)
                                        )
                                    })
                                    .unwrap_or_else(|| "--".into()),
                            );
                            kv(ui, "实时速度", human_speed(st.meter.bytes_per_second()));
                            kv(ui, "平均速度", {
                                let e = st.elapsed_secs();
                                let b = st.session.as_ref().map(|s| s.received_bytes).unwrap_or(0);
                                if e > 0.5 && b > 0 {
                                    human_speed(b as f64 / e)
                                } else {
                                    "--".into()
                                }
                            });
                            kv(ui, "已用时间", human_duration(st.elapsed_secs()));
                            kv(
                                ui,
                                "预计剩余",
                                st.eta_secs()
                                    .map(human_duration)
                                    .unwrap_or_else(|| "--".into()),
                            );
                            kv(
                                ui,
                                "最后收包",
                                st.last_frame
                                    .map(|t| format!("{:.1} 秒前", t.elapsed().as_secs_f32()))
                                    .unwrap_or_else(|| "--".into()),
                            );
                            kv(
                                ui,
                                "文件 CRC32",
                                st.session
                                    .as_ref()
                                    .map(|s| format!("{:08x}", s.file_crc))
                                    .unwrap_or_else(|| "--".into()),
                            );
                            kv(
                                ui,
                                "实算 CRC32",
                                st.computed_crc
                                    .map(|c| format!("{c:08x}"))
                                    .unwrap_or_else(|| "--".into()),
                            );
                            kv(
                                ui,
                                "保存路径",
                                st.saved_path
                                    .as_ref()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_else(|| st.save_dir.display().to_string()),
                            );
                            kv(
                                ui,
                                "保存文件名",
                                st.session
                                    .as_ref()
                                    .map(|s| s.safe_name.clone())
                                    .unwrap_or_else(|| "--".into()),
                            );
                            kv(
                                ui,
                                "有效帧 / 重复帧",
                                format!("{} / {}", st.frames_ok, st.dup),
                            );
                            kv(
                                ui,
                                "已收字符数",
                                format!("{} (忽略 {})", st.chars_in, st.chars_ignored),
                            );
                            kv(ui, "输入源", st.source.clone());
                            kv(
                                ui,
                                "非法帧 / 乱序 / 超长",
                                format!("{} / {} / {}", st.frames_bad, st.gap, st.oversize),
                            );
                            kv(ui, "二维码刷新次数", st.qr_serial.to_string());
                            ui.end_row();
                        });

                    ui.add_space(8.0);
                    ui.separator();
                    ui.label(egui::RichText::new("日志").strong());
                    egui::ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .max_height(150.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for line in st.log.iter() {
                                ui.label(egui::RichText::new(line).monospace().size(11.5));
                            }
                        });
                });
        });
    }
}
