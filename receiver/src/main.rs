#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod state;
mod ui;
mod worker;

use std::sync::{Arc, Mutex};

fn main() -> eframe::Result<()> {
    keycopy_core::sys::set_dpi_aware();
    keycopy_core::log::install_panic_hook();
    let exe_dir = keycopy_core::sys::exe_dir();
    keycopy_core::log::init(exe_dir.join("receiver.log"));
    let save_dir = exe_dir.join("received");
    keycopy_core::logln!("receiver start, save_dir={}", save_dir.display());

    let state = Arc::new(Mutex::new(state::ReceiverState::new(save_dir)));

    let (hook_tx, hook_rx) = std::sync::mpsc::channel::<char>();
    match keycopy_core::hook::spawn_key_capture(hook_tx) {
        Ok(()) => {
            let mut st = state.lock().unwrap();
            st.hook_ok = true;
            st.log_line("键盘钩子已启动: 正在监听全部按键 (WH_KEYBOARD_LL)");
        }
        Err(e) => {
            let mut st = state.lock().unwrap();
            st.log_line(format!("键盘钩子启动失败: {e}"));
        }
    }

    let (tx, rx) = std::sync::mpsc::channel::<(char, worker::KeySrc)>();
    let tx_hook = tx.clone();
    std::thread::Builder::new()
        .name("hook-fwd".into())
        .spawn(move || {
            while let Ok(c) = hook_rx.recv() {
                if tx_hook.send((c, worker::KeySrc::Hook)).is_err() {
                    break;
                }
            }
        })
        .expect("spawn hook-fwd");

    worker::spawn(rx, state.clone());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("key-copy 接收端")
            .with_inner_size([800.0, 900.0])
            .with_min_inner_size([700.0, 720.0]),
        ..Default::default()
    };
    keycopy_core::logln!("receiver: creating window");
    let res = eframe::run_native(
        "key-copy receiver",
        options,
        Box::new(move |cc| Ok(Box::new(ui::ReceiverApp::new(cc, state, tx)))),
    );
    if let Err(e) = &res {
        keycopy_core::log::write(&format!("run_native error: {e:?}"));
        keycopy_core::sys::message_box(&format!(
            "接收端启动失败:\n{e:?}\n\n详情见程序目录下的 receiver.log"
        ));
    } else {
        keycopy_core::logln!("receiver: window loop finished");
    }
    res
}
