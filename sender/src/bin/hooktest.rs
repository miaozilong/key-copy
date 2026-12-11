//! Minimal hook + injection self check (diagnostic tool).

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use keycopy_core::inject::{self, InjectMode};

fn main() {
    let listen_only = std::env::args().any(|a| a == "--listen");
    let (tx, rx) = std::sync::mpsc::channel();
    match keycopy_core::hook::spawn_key_capture(tx) {
        Ok(()) => println!("hook installed"),
        Err(e) => {
            println!("hook failed: {e}");
            return;
        }
    }
    if listen_only {
        let secs: u64 = std::env::args()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(10);
        println!("listening {secs}s ...");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        let mut count = 0;
        while std::time::Instant::now() < deadline {
            if let Ok(c) = rx.recv_timeout(Duration::from_millis(200)) {
                count += 1;
                println!("  {:?} stats={:?}", c, keycopy_core::hook::stats());
            }
        }
        println!(
            "total {count} chars, stats={:?}",
            keycopy_core::hook::stats()
        );
        return;
    }
    std::thread::sleep(Duration::from_millis(400));
    let stop = AtomicBool::new(false);
    for mode in [InjectMode::VirtualKey, InjectMode::Unicode] {
        match inject::send_text("abc/init;", mode, Duration::from_millis(5), &stop, |_| {}) {
            Ok(o) => println!("inject {:?} -> {:?}", mode, o),
            Err(e) => println!("inject {:?} failed: {e}", mode),
        }
        let mut got = String::new();
        while let Ok(c) = rx.recv_timeout(Duration::from_millis(400)) {
            got.push(c);
        }
        println!("  received: {:?}", got);
        println!("  stats: {:?}", keycopy_core::hook::stats());
    }
}
