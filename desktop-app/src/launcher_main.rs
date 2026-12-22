//! `KotoyoseDesktop.exe`。install root に置く小さな起動 exe で、インストーラーが記録した今の版の本体を開いて終わる。
//!
//! 本体の lib (WebView2 など) には依存しない。install root には `WebView2Loader.dll` を置かないため。

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
#[path = "launch.rs"]
#[allow(dead_code)]
mod launch;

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
        ffi::OsString,
        os::windows::ffi::OsStringExt,
        process::{Command, ExitCode},
        ptr::null_mut,
    };

    use windows_sys::Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
        UI::WindowsAndMessaging::{AllowSetForegroundWindow, MB_ICONERROR, MB_OK, MessageBoxW},
    };

    use crate::launch;

    const ARP: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\KotoyoseChild";

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain([0]).collect()
    }

    fn installed(name: &str) -> Option<String> {
        let mut value = [0u16; 1024];
        let mut size = std::mem::size_of_val(&value) as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                wide(ARP).as_ptr(),
                wide(name).as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                value.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status != ERROR_SUCCESS || size <= 2 {
            return None;
        }
        OsString::from_wide(&value[..size as usize / 2 - 1])
            .into_string()
            .ok()
    }

    pub fn run() -> ExitCode {
        let started = start();
        if let Err(reason) = &started {
            let text =
                format!("Kotoyose could not start.\n\n{reason}\n\nRun Kotoyose Child Setup again.");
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

    /// 起動 exe のあるフォルダ (= install root) の下の、記録された版の本体を起動する。引数はそのまま渡す。
    fn start() -> Result<(), String> {
        let own = std::env::current_exe().map_err(|error| error.to_string())?;
        let root = own.parent().ok_or("The install folder is unknown.")?;
        let folder = installed("InstalledBuildDirectory")
            .or_else(|| installed("DisplayVersion"))
            .ok_or("The installed version is not recorded.")?;
        let app = launch::installed_app(root, &folder)
            .filter(|app| app.is_file())
            .ok_or("The Desktop app of the installed version is missing.")?;
        let mut command = Command::new(&app);
        // 引数は受けた形のまま渡す (引用符の付け直しで変えない)。
        for argument in std::env::args_os().skip(1) {
            command.arg(argument);
        }
        if let Some(bin) = app.parent() {
            command.current_dir(bin);
        }
        let child = command.spawn().map_err(|error| error.to_string())?;
        // 利用者がこの exe を開いた直後なので、前に出る権利を本体へ渡す (2 つ目の起動が既存の窓を前に出すため)。
        unsafe { AllowSetForegroundWindow(child.id()) };
        Ok(())
    }
}
