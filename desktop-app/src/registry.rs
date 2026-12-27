//! インストーラーが `HKCU` に書いた、今の版の記録の読み取り。Windows だけ。
//!
//! 起動 exe (`launcher_main.rs`) もこのファイルを取り込むので、標準ライブラリと windows-sys だけを使う。

use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr::null_mut};

use windows_sys::Win32::{
    Foundation::ERROR_SUCCESS,
    System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
};

const ARP: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\KotoyoseChild";

pub fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

fn value(name: &str) -> Option<String> {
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

/// 今の版のフォルダ名。
pub fn installed_folder() -> Option<String> {
    value("InstalledBuildDirectory").or_else(|| value("DisplayVersion"))
}

/// この PC を Host として入れたか (`setup.nsi` が書く)。
pub fn is_host() -> bool {
    value("Role").is_some_and(|role| role == "host")
}

/// この PC の Host の URL (`host-app/src/registry.rs` が書く)。
pub fn host_url() -> Option<String> {
    value("HostUrl")
}
