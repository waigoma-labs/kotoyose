//! タスクバーのボタンの操作 (点滅・数字の重ね絵)。

use std::{
    mem::size_of,
    panic::{AssertUnwindSafe, catch_unwind},
};

use tao::{
    platform::windows::WindowExtWindows,
    window::{Icon, Window},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        FLASHW_STOP, FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FlashWindowEx, GetForegroundWindow,
        IsIconic,
    },
};

use crate::badge;

fn flash_with(window: &Window, flags: u32) {
    let info = FLASHWINFO {
        cbSize: size_of::<FLASHWINFO>() as u32,
        hwnd: window.hwnd() as HWND,
        dwFlags: flags,
        // `FLASHW_TIMERNOFG` と合わせて、窓が前面に来るまで光らせ続ける。
        uCount: 0,
        dwTimeout: 0,
    };
    unsafe { FlashWindowEx(&info) };
}

/// ボタンを、窓が前面に来るまで点滅させる。窓が前面にあるとき (最小化していない) は何もしない。
pub fn flash(window: &Window) {
    let hwnd = window.hwnd() as HWND;
    let foreground = unsafe { GetForegroundWindow() == hwnd && IsIconic(hwnd) == 0 };
    if !foreground {
        flash_with(window, FLASHW_TRAY | FLASHW_TIMERNOFG);
    }
}

pub fn stop_flash(window: &Window) {
    flash_with(window, FLASHW_STOP);
}

/// 重ね絵を付ける (`Some("3")`) か外す (`None`)。反映できたら true。
///
/// tao は重ね絵を付けるとき、COM の失敗で `panic` する (`unwrap`)。窓ごと落ちないように受け止める。
/// これは `panic = "unwind"` (workspace の既定) が前提で、`panic = "abort"` にすると効かなくなる。
pub fn set_overlay(window: &Window, label: Option<&str>) -> bool {
    let icon = match label {
        Some(label) => {
            let size = (16.0 * window.scale_factor()).round().clamp(16.0, 64.0) as u32;
            match Icon::from_rgba(badge::render(size, label), size, size) {
                Ok(icon) => Some(icon),
                Err(_) => return false,
            }
        }
        None => None,
    };
    catch_unwind(AssertUnwindSafe(|| window.set_overlay_icon(icon.as_ref()))).is_ok()
}
