//! Kotoyose デスクトップアプリ (`kotoyose-desktop.exe`)。Console の Chat を専用の窓で開く薄い外枠。
//!
//! 窓と WebView は Windows だけ (`app`)。ほかの部分は純粋な関数と型にしてあり、Linux でも試験できる。

pub mod attention;
pub mod badge;
pub mod child;
pub mod config;
pub mod console_url;
pub mod inbox;
pub mod ipc;
pub mod launch;
pub mod local_log;
pub mod page;
pub mod place;
pub mod policy;
pub mod toast;
pub mod update;

#[cfg(windows)]
pub mod app;
#[cfg(windows)]
mod autostart;
#[cfg(windows)]
mod foreground;
#[cfg(windows)]
mod instance;
#[cfg(windows)]
mod local_host;
#[cfg(windows)]
mod place_windows;
#[cfg(windows)]
mod properties;
#[cfg(windows)]
mod registry;
#[cfg(windows)]
mod shell;
#[cfg(windows)]
mod taskbar;
#[cfg(windows)]
mod toast_windows;
