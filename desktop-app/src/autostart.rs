//! Windows のサインイン時に開く設定 (`HKCU\...\Run`)。Windows だけ。指すのは固定の場所の起動 exe。
//!
//! アンインストールと、Desktop app を外す再インストールは、インストーラーがこの値を消す。

use std::{path::Path, ptr::null_mut};

use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    },
};

use crate::shell::wide;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// インストーラー (`setup.nsi`) が消すのと同じ名前。
const VALUE: &str = "KotoyoseDesktop";

fn command(launcher: &Path) -> String {
    format!("\"{}\"", launcher.display())
}

/// この起動 exe が登録されているか。
pub fn enabled(launcher: &Path) -> bool {
    let mut value = [0u16; 1024];
    let mut size = std::mem::size_of_val(&value) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(RUN).as_ptr(),
            wide(VALUE).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS || size <= 2 {
        return false;
    }
    String::from_utf16_lossy(&value[..size as usize / 2 - 1])
        .eq_ignore_ascii_case(&command(launcher))
}

pub fn set(launcher: &Path, enabled: bool) -> Result<(), String> {
    let status = if enabled {
        let data = wide(&command(launcher));
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(RUN).as_ptr(),
                wide(VALUE).as_ptr(),
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * size_of::<u16>()) as u32,
            )
        }
    } else {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN).as_ptr(), wide(VALUE).as_ptr()) }
    };
    match status {
        ERROR_SUCCESS => Ok(()),
        ERROR_FILE_NOT_FOUND if !enabled => Ok(()),
        code => Err(std::io::Error::from_raw_os_error(code as i32).to_string()),
    }
}
