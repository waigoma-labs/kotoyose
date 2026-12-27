#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    kotoyose_host::app::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("kotoyose-host runs on Windows only. Elsewhere, start kotoyose-server from systemd.");
    std::process::exit(2);
}
