#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod state;
mod ui;
mod worker;

use std::sync::{Arc, Mutex};

fn main() -> eframe::Result<()> {
    keycopy_core::sys::set_dpi_aware();
    keycopy_core::log::install_panic_hook();
    let exe_dir = keycopy_core::sys::exe_dir();
    keycopy_core::log::init(exe_dir.join("sender.log"));
    keycopy_core::logln!("sender start");

    let state = Arc::new(Mutex::new(state::SenderState::new()));

    // Head-less mode for automated tests:
    //   sender.exe --headless --file <path> [--interval 1] [--delay 1] [--filter RustDesk]
    let argv: Vec<String> = std::env::args().collect();
    if argv.iter().any(|a| a == "--headless") {
        return run_headless(state, &argv);
    }

    worker::spawn(state.clone());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("key-copy 发送端")
            .with_inner_size([860.0, 780.0])
            .with_min_inner_size([760.0, 640.0]),
        ..Default::default()
    };
    keycopy_core::logln!("sender: creating window");
    let res = eframe::run_native(
        "key-copy sender",
        options,
        Box::new(move |cc| Ok(Box::new(ui::SenderApp::new(cc, state)))),
    );
    if let Err(e) = &res {
        keycopy_core::log::write(&format!("run_native error: {e:?}"));
        keycopy_core::sys::message_box(&format!(
            "发送端启动失败:\n{e:?}\n\n详情见程序目录下的 sender.log"
        ));
    } else {
        keycopy_core::logln!("sender: window loop finished");
    }
    res
}

fn arg_value(argv: &[String], name: &str) -> Option<String> {
    argv.iter()
        .position(|a| a == name)
        .and_then(|i| argv.get(i + 1))
        .cloned()
}

fn run_headless(state: Arc<Mutex<state::SenderState>>, argv: &[String]) -> eframe::Result<()> {
    let file = arg_value(argv, "--file").unwrap_or_else(|| {
        eprintln!("--headless 需要 --file <路径>");
        std::process::exit(2);
    });
    {
        let mut st = state.lock().unwrap();
        if let Some(v) = arg_value(argv, "--interval").and_then(|s| s.parse().ok()) {
            st.params.interval_ms = v;
        }
        if let Some(v) = arg_value(argv, "--delay").and_then(|s| s.parse().ok()) {
            st.params.start_delay_s = v;
        }
        if let Some(v) = arg_value(argv, "--retry").and_then(|s| s.parse().ok()) {
            st.params.retry_ms = v;
        }
        if let Some(v) = arg_value(argv, "--max-retries").and_then(|s| s.parse().ok()) {
            st.params.max_retries = v;
        }
        if let Some(v) = arg_value(argv, "--filter") {
            st.params.window_filter = v;
        }
        st.file = Some(std::path::PathBuf::from(&file));
        st.log_line(format!("headless 发送 {file}"));
    }
    worker::spawn(state.clone());
    {
        let mut st = state.lock().unwrap();
        st.stop.store(false, std::sync::atomic::Ordering::SeqCst);
        st.start_req = Some(std::path::PathBuf::from(&file));
        st.phase = state::Phase::CountingDown;
    }

    let mut last_msg = String::new();
    let started = std::time::Instant::now();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let (phase, msg, acked, total, retr) = {
            let st = state.lock().unwrap();
            (
                st.phase,
                st.message.clone(),
                st.acked,
                st.chunk_count,
                st.retransmits,
            )
        };
        if msg != last_msg {
            let line = format!(
                "[{:>6.1}s] {:<12} {:<7}/{} 重发 {} | {}",
                started.elapsed().as_secs_f32(),
                phase.label(),
                acked,
                total,
                retr,
                msg
            );
            println!("{line}");
            keycopy_core::log::write(&line);
            last_msg = msg;
        }
        if !phase.is_busy() && phase != state::Phase::Idle {
            println!("最终状态: {}", phase.label());
            std::process::exit(if phase == state::Phase::Done { 0 } else { 1 });
        }
        if started.elapsed().as_secs() > 1800 {
            eprintln!("超时退出");
            std::process::exit(1);
        }
    }
}
