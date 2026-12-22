//! Windows のシェルの小さな操作 (既定のブラウザ、メッセージ、アプリケーション ID)。

use std::ptr::{null, null_mut};

use windows_sys::Win32::UI::{
    Shell::{SetCurrentProcessExplicitAppUserModelID, ShellExecuteW},
    WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW, SW_SHOWNORMAL},
};

/// タスクバーのグループ化・ピン留め・通知の発信元に使う識別子。
pub const APP_USER_MODEL_ID: &str = "Kotoyose.Desktop";

pub fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn set_app_user_model_id() {
    unsafe { SetCurrentProcessExplicitAppUserModelID(wide(APP_USER_MODEL_ID).as_ptr()) };
}

/// 既定のブラウザで開く。呼ぶ前に `policy` が https の外部リンクだと確かめてあること。
pub fn open_external(url: &str) {
    unsafe {
        ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wide(url).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}

/// 窓が出せないときにだけ使う (GUI サブシステムなので、標準エラー出力は誰にも見えない)。
pub fn error_box(text: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(text).as_ptr(),
            wide("Kotoyose").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
