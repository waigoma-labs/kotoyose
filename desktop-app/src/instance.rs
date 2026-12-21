//! 単一起動。2 つ目の起動は、動いている窓を前に出して終わる。

use std::{ffi::c_void, ptr::null};

use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM},
    System::Threading::CreateMutexW,
    UI::WindowsAndMessaging::{
        EnumWindows, GetPropW, IsIconic, SW_RESTORE, SetForegroundWindow, SetPropW, ShowWindow,
    },
};

use crate::shell::wide;

/// セッション内で 1 つ (`Local\`)。ほかのユーザーの起動とは干渉しない。
const MUTEX: &str = r"Local\KotoyoseDesktop";
/// 窓に付ける印。2 つ目の起動が前に出す窓を見つけるのに使う。
const WINDOW_PROP: &str = "Kotoyose.Desktop.Window";

/// 最初の起動が持つ。プロセスが終わるまで保持する。
pub struct Guard(HANDLE);

impl Drop for Guard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

pub enum Start {
    First(Guard),
    AlreadyRunning,
}

pub fn acquire() -> Start {
    let handle = unsafe { CreateMutexW(null(), 0, wide(MUTEX).as_ptr()) };
    // 先に作られていたとき、`CreateMutexW` は既存のハンドルを返してエラーコードだけを立てる。
    // 名前が別の主体 (別の権限のプロセス) に取られていて開けないとき (`ACCESS_DENIED`) はハンドルが空になるので、
    // これも動いているものがあるとみなす。
    if handle.is_null() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if !handle.is_null() {
            unsafe { CloseHandle(handle) };
        }
        return Start::AlreadyRunning;
    }
    Start::First(Guard(handle))
}

/// 窓に印を付ける。`hwnd` は tao の `WindowExtWindows::hwnd()`。
pub fn mark_window(hwnd: isize) {
    unsafe {
        SetPropW(
            hwnd as HWND,
            wide(WINDOW_PROP).as_ptr(),
            std::ptr::dangling_mut::<c_void>(),
        )
    };
}

/// 動いている窓を探して前に出す。見つからなければ (起動の途中など) 何もしない。
pub fn activate_existing() {
    unsafe { EnumWindows(Some(activate), 0) };
}

unsafe extern "system" fn activate(hwnd: HWND, _: LPARAM) -> i32 {
    unsafe {
        if GetPropW(hwnd, wide(WINDOW_PROP).as_ptr()).is_null() {
            return 1;
        }
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
    }
    0
}
