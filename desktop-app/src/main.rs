// リリースでは黒いコンソールを出さない。
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    kotoyose_desktop::app::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("kotoyose-desktop runs on Windows only.");
    std::process::exit(2);
}
