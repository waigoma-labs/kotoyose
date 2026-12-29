//! `HKCU` の、インストーラーの記録とサインイン時の起動。
use std::{io, path::Path, ptr::null_mut};

use kotoyose_tray::windows::{UNINSTALL, read_text, wide};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteKeyValueW,
        RegOpenKeyExW, RegSetKeyValueW, RegSetValueExW,
    },
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// サインイン時の起動 (`setup.nsi` と同じ)。
const RUN_VALUE: &str = "KotoyoseHost";
/// デスクトップアプリが読む、この PC の Host の URL (`desktop-app/src/registry.rs`)。
const HOST_URL: &str = "HostUrl";

fn check(code: WIN32_ERROR) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// 今の版のフォルダ名。
pub fn installed_folder() -> Option<String> {
    read_text(UNINSTALL, "InstalledBuildDirectory")?
        .into_string()
        .ok()
}

/// インストーラーの記録があるときだけ書く (無いキーは作らない)。
pub fn publish_url(url: &str) -> io::Result<()> {
    let mut key: HKEY = null_mut();
    // SAFETY: 文字列は NUL で終わり、`key` は書き込み先。
    let code = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(UNINSTALL).as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    if code == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    check(code)?;
    let value = wide(url);
    // SAFETY: `key` は上で開いたもので、`value` は NUL で終わる UTF-16。
    let code = unsafe {
        let code = RegSetValueExW(
            key,
            wide(HOST_URL).as_ptr(),
            0,
            REG_SZ,
            value.as_ptr().cast(),
            size_of_val(value.as_slice()) as u32,
        );
        RegCloseKey(key);
        code
    };
    check(code)
}

pub fn starts_at_sign_in() -> bool {
    read_text(RUN, RUN_VALUE).is_some()
}

pub fn set_start_at_sign_in(exe: &Path, enabled: bool) -> io::Result<()> {
    if enabled {
        let command = wide(format!("\"{}\"", exe.display()));
        // SAFETY: 文字列は NUL で終わり、長さは終わりの NUL を含むバイト数。
        check(unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(RUN).as_ptr(),
                wide(RUN_VALUE).as_ptr(),
                REG_SZ,
                command.as_ptr().cast(),
                size_of_val(command.as_slice()) as u32,
            )
        })
    } else {
        // SAFETY: 文字列は NUL で終わる。
        let code = unsafe {
            RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                wide(RUN).as_ptr(),
                wide(RUN_VALUE).as_ptr(),
            )
        };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check(code)
    }
}
