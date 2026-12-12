//! Sender GUI.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use keycopy_core::inject::InjectMode;
use keycopy_core::stats::{human_bytes, human_duration, human_speed};

use crate::state::{Phase, SenderState};

fn install_cjk_font(ctx: &egui::Context) {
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

pub struct SenderApp {
    state: Arc<Mutex<SenderState>>,
    last_repaint: Instant,
}

impl SenderApp {
    pub fn new(cc: &eframe::CreationContext<'_>, state: Arc<Mutex<SenderState>>) -> Self {
        install_cjk_font(&cc.egui_ctx);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        Self {
            state,
            last_repaint: Instant::now(),
        }
    }
}

fn kv(ui: &mut egui::Ui, key: &str, value: impl Into<egui::WidgetText>) {
    ui.label(egui::RichText::new(key).weak().size(13.0));
    ui.label(value.into());
    ui.end_row();
}

impl eframe::App for SenderApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx_owned = ui.ctx().clone();
        let ctx = &ctx_owned;
        if self.last_repaint.elapsed().as_millis() > 120 {
            self.last_repaint = Instant::now();
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }

        // ---- snapshot + parameter editing ----
        let (busy, phase, message, mut params, file, region, dropped) = {
            let st = self.state.lock().unwrap();
            (
                st.busy(),
                st.phase,
                st.message.clone(),
                st.params.clone(),
                st.file.clone(),
                st.region,
                ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf())),
            )
        };

        egui::Panel::top("hdr").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("key-copy 发送端").size(20.0).strong());
                ui.add_space(10.0);
                let color = match phase {
                    Phase::Idle => egui::Color32::from_rgb(150, 150, 150),
                    Phase::CountingDown | Phase::WaitingInit | Phase::Handshake => {
                        egui::Color32::from_rgb(230, 180, 70)
                    }
                    Phase::Sending | Phase::Finishing => egui::Color32::from_rgb(80, 190, 90),
                    Phase::Done => egui::Color32::from_rgb(80, 150, 240),
                    Phase::Stopped => egui::Color32::from_rgb(200, 200, 90),
                    Phase::Failed => egui::Color32::from_rgb(230, 90, 90),
                };
                ui.label(
                    egui::RichText::new(format!("● {}", phase.label()))
                        .color(color)
                        .size(15.0),
                );
            });
            ui.add_space(2.0);
            ui.label(egui::RichText::new(&message).size(13.0));
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // ---------- file ----------
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.label(egui::RichText::new("1. 选择文件").strong());
                        ui.horizontal(|ui| {
                            let pick = ui.add_enabled(!busy, egui::Button::new("选择文件…"));
                            if pick.clicked() {
                                if let Some(p) = rfd::FileDialog::new()
                                    .set_title("选择要发送的文件")
                                    .pick_file()
                                {
                                    let mut st = self.state.lock().unwrap();
                                    st.file = Some(p);
                                    st.log_line("已选择文件");
                                }
                            }
                            let label = match &file {
                                Some(p) => p.display().to_string(),
                                None => "（未选择文件，可拖拽到窗口内）".to_string(),
                            };
                            ui.label(egui::RichText::new(label).monospace().size(12.5));
                        });
                    });
                    ui.add_space(6.0);

                    // ---------- qr region ----------
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.label(egui::RichText::new("2. 接收端二维码（屏幕区域）").strong());
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(!busy, egui::Button::new("自动定位二维码"))
                                .clicked()
                            {
                                self.state.lock().unwrap().locate_req = true;
                            }
                            let rtext = match region {
                                Some((x, y, w, h)) => format!("x={x} y={y} w={w} h={h}"),
                                None => "未定位（发送时会自动定位全屏）".to_string(),
                            };
                            ui.label(egui::RichText::new(rtext).monospace().size(12.0));
                        });
                        let (qr_text, qr_age) = {
                            let st = self.state.lock().unwrap();
                            (
                                st.qr_text.clone(),
                                st.qr_at.map(|t| t.elapsed().as_secs_f32()),
                            )
                        };
                        ui.label(
                            egui::RichText::new(match (qr_text.is_empty(), qr_age) {
                                (true, _) => "当前识别: --".to_string(),
                                (false, Some(age)) => {
                                    format!("当前识别: {qr_text}  ({age:.1}s 前)")
                                }
                                (false, None) => format!("当前识别: {qr_text}"),
                            })
                            .monospace()
                            .size(12.5)
                            .color(egui::Color32::from_rgb(150, 200, 255)),
                        );
                    });
                    ui.add_space(6.0);

                    // ---------- parameters ----------
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.label(egui::RichText::new("3. 传输参数").strong());
                        egui::Grid::new("params")
                            .num_columns(2)
                            .spacing([16.0, 8.0])
                            .show(ui, |ui| {
                                ui.label("每字符间隔 (ms)");
                                ui.add_enabled(
                                    !busy,
                                    egui::Slider::new(&mut params.interval_ms, 0..=20).step_by(1.0),
                                );
                                ui.end_row();

                                ui.label("起始延时 (秒)");
                                ui.add_enabled(
                                    !busy,
                                    egui::Slider::new(&mut params.start_delay_s, 0..=15),
                                );
                                ui.end_row();

                                ui.label("重发超时 (ms)");
                                ui.add_enabled(
                                    !busy,
                                    egui::Slider::new(&mut params.retry_ms, 200..=5000)
                                        .step_by(50.0),
                                );
                                ui.end_row();

                                ui.label("最大重试次数 (0 = 一直重发)");
                                ui.add_enabled(
                                    !busy,
                                    egui::DragValue::new(&mut params.max_retries).range(0..=9999),
                                );
                                ui.end_row();

                                ui.label("注入方式");
                                ui.add_enabled_ui(!busy, |ui| {
                                    egui::ComboBox::from_id_salt("inject-mode")
                                        .selected_text(params.inject.label())
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut params.inject,
                                                InjectMode::VirtualKey,
                                                InjectMode::VirtualKey.label(),
                                            );
                                            ui.selectable_value(
                                                &mut params.inject,
                                                InjectMode::Unicode,
                                                InjectMode::Unicode.label(),
                                            );
                                        });
                                });
                                ui.end_row();

                                ui.label("发送前自动激活窗口");
                                ui.add_enabled(
                                    !busy,
                                    egui::Checkbox::new(
                                        &mut params.auto_activate,
                                        "自动切到二维码所在窗口",
                                    ),
                                );
                                ui.end_row();

                                ui.label("目标窗口标题包含 (可空)");
                                ui.add_enabled(
                                    !busy,
                                    egui::TextEdit::singleline(&mut params.window_filter)
                                        .hint_text("例如 RustDesk，留空则不检查"),
                                );
                                ui.end_row();
                            });
                    });
                    ui.add_space(6.0);

                    // ---------- actions ----------
                    let can_send = !busy && file.is_some();
                    ui.horizontal(|ui| {
                        let send = ui.add_enabled(
                            can_send,
                            egui::Button::new(egui::RichText::new("发送").size(18.0).strong())
                                .min_size(egui::vec2(150.0, 44.0)),
                        );
                        if send.clicked() {
                            let mut st = self.state.lock().unwrap();
                            if let Some(path) = st.file.clone() {
                                st.stop.store(false, std::sync::atomic::Ordering::SeqCst);
                                st.start_req = Some(path);
                                st.phase = Phase::CountingDown;
                                st.acked = 0;
                                st.retransmits = 0;
                                st.sent_chunks = 0;
                            }
                        }
                        let stop = ui.add_enabled(
                            busy,
                            egui::Button::new(egui::RichText::new("停止").size(18.0).strong())
                                .min_size(egui::vec2(150.0, 44.0)),
                        );
                        if stop.clicked() {
                            self.state.lock().unwrap().request_stop();
                        }
                        if let Some(count) = self.state.lock().unwrap().countdown {
                            ui.label(
                                egui::RichText::new(format!("{count} 秒后开始，请切换到远端窗口"))
                                    .size(15.0)
                                    .color(egui::Color32::from_rgb(240, 200, 90)),
                            );
                        }
                    });
                    ui.add_space(8.0);

                    // ---------- progress ----------
                    let st = self.state.lock().unwrap();
                    let frac = st.progress();
                    let bar = format!(
                        "{:.1}%  ({} / {} 块)",
                        frac * 100.0,
                        st.acked,
                        st.chunk_count
                    );
                    let bar_width = ui.available_width();
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .desired_width(bar_width)
                            .text(bar),
                    );
                    ui.add_space(8.0);
                    egui::Grid::new("stats")
                        .num_columns(2)
                        .spacing([18.0, 7.0])
                        .striped(true)
                        .show(ui, |ui| {
                            kv(
                                ui,
                                "文件",
                                st.file
                                    .as_ref()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_else(|| "--".into()),
                            );
                            kv(
                                ui,
                                "文件大小",
                                format!("{} ({} 字节)", human_bytes(st.file_size), st.file_size),
                            );
                            kv(ui, "文件 CRC32", format!("{:08x}", st.file_crc));
                            kv(ui, "块大小", format!("{} 字节", st.chunk_size));
                            kv(ui, "总块数", st.chunk_count.to_string());
                            kv(
                                ui,
                                "当前块",
                                format!("{} / {}", st.cur_idx.min(st.chunk_count), st.chunk_count),
                            );
                            kv(ui, "已确认块", format!("{} / {}", st.acked, st.chunk_count));
                            kv(ui, "已发送帧", st.sent_chunks.to_string());
                            kv(ui, "重发次数", st.retransmits.to_string());
                            kv(ui, "已注入字符", st.chars_sent.to_string());
                            kv(ui, "会话 ID", format!("{:08x}", st.sid));
                            kv(
                                ui,
                                "已完成字节",
                                human_bytes(st.acked as u64 * st.chunk_size as u64),
                            );
                            kv(ui, "实时速度", human_speed(st.meter.bytes_per_second()));
                            kv(ui, "已用时间", human_duration(st.elapsed_secs()));
                            kv(
                                ui,
                                "预计剩余",
                                st.eta_secs()
                                    .map(human_duration)
                                    .unwrap_or_else(|| "--".into()),
                            );
                            kv(ui, "注入方式", st.params.inject.label());
                        });
                    drop(st);

                    ui.add_space(8.0);
                    ui.separator();
                    ui.label(egui::RichText::new("日志").strong());
                    let st = self.state.lock().unwrap();
                    egui::ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .max_height(160.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for line in st.log.iter() {
                                ui.label(egui::RichText::new(line).monospace().size(11.5));
                            }
                        });
                });
        });

        // write parameters back
        if !busy {
            let mut st = self.state.lock().unwrap();
            st.params = params;
        }
        // drag & drop
        if let Some(p) = dropped {
            if !busy {
                let mut st = self.state.lock().unwrap();
                st.file = Some(p);
                st.log_line("已通过拖拽选择文件");
            }
        }
    }
}
