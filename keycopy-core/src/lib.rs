//! key-copy core: transport protocol, QR payloads, Windows plumbing.

pub mod log;
pub mod proto;
pub mod qrtext;
pub mod stats;

#[cfg(windows)]
pub mod hook;
#[cfg(windows)]
pub mod inject;
#[cfg(windows)]
pub mod screen;
#[cfg(windows)]
pub mod sys;
