//! `KotoyoseDesktop.exe`。install root に置く小さな起動 exe で、インストーラーが記録した今の版の本体を開いて終わる。
//!
//! 本体の lib (WebView2 など) には依存しない。install root には `WebView2Loader.dll` を置かないため。

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
#[path = "launch.rs"]
#[allow(dead_code)]
mod launch;

#[cfg(windows)]
#[path = "registry.rs"]
#[allow(dead_code)]
mod registry;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    windows::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The Kotoyose launcher runs on Windows only.");
    std::process::exit(2);
}

#[cfg(windows)]
mod windows {
    use std::{
        process::{Command, ExitCode},
        ptr::null_mut,
    };

    use windows_sys::Win32::{
        System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyValueW},
        UI::WindowsAndMessaging::{AllowSetForegroundWindow, MB_ICONERROR, MB_OK, MessageBoxW},
    };

    use crate::{
        launch::{self, Launch},
        registry::{self, wide},
    };

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    pub fn run() -> ExitCode {
        let started = start();
        if let Err(reason) = &started {
            let text =
                format!("Kotoyose could not start.\n\n{reason}\n\nRun Kotoyose Setup again.");
            unsafe {
                MessageBoxW(
                    null_mut(),
                    wide(&text).as_ptr(),
                    wide("Kotoyose").as_ptr(),
                    MB_OK | MB_ICONERROR,
                );
            }
        }
        ExitCode::from(u8::from(started.is_err()))
    }

    /// 起動 exe のあるフォルダ (= install root) の下の、記録された版の本体を起動する。`--sign-in` のほかの引数は
    /// そのまま渡す。
    fn start() -> Result<(), String> {
        let own = std::env::current_exe().map_err(|error| error.to_string())?;
        let root = own.parent().ok_or("The install folder is unknown.")?;
        let folder = registry::installed_folder();
        let args = std::env::args_os().skip(1);
        let (app, args) = match launch::plan(root, folder.as_deref(), args, |app| app.is_file()) {
            Launch::Open { app, args } => (app, args),
            Launch::ForgetSignIn => {
                unsafe {
                    RegDeleteKeyValueW(
                        HKEY_CURRENT_USER,
                        wide(RUN).as_ptr(),
                        wide(launch::RUN_VALUE).as_ptr(),
                    )
                };
                return Ok(());
            }
            Launch::Quiet => return Ok(()),
            Launch::Fail(reason) => return Err(reason.into()),
        };
        let mut command = Command::new(&app);
        // 引数は受けた形のまま渡す (引用符の付け直しで変えない)。
        command.args(args);
        if let Some(bin) = app.parent() {
            command.current_dir(bin);
        }
        let child = command.spawn().map_err(|error| error.to_string())?;
        // 利用者がこの exe を開いた直後なので、前に出る権利を本体へ渡す (2 つ目の起動が既存の窓を前に出すため)。
        unsafe { AllowSetForegroundWindow(child.id()) };
        Ok(())
    }
}
