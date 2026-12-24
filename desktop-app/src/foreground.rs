//! 前面の窓の扱い。更新の再起動が、利用者の作業の邪魔をしないために使う。Windows だけ。
//!
//! tao の `is_focused` は、キーボードの焦点が WebView2 の子の窓にある間は false になるので使わない。

use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, GA_ROOTOWNER, GWL_EXSTYLE, GetAncestor, GetForegroundWindow,
        GetWindowLongW, GetWindowPlacement, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SetForegroundWindow, SetWindowPos, WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED, WS_EX_TOPMOST,
    },
};

pub fn current() -> HWND {
    unsafe { GetForegroundWindow() }
}

/// `hwnd` か、それが持つ窓 (ファイルを選ぶダイアログなど) が前面にある。
pub fn is_in_front(hwnd: isize) -> bool {
    let front = current();
    !front.is_null() && unsafe { GetAncestor(front, GA_ROOTOWNER) } == hwnd as HWND
}

/// 起動し直した窓を、直前まで前面にあった `before` のすぐ後ろに置く。前面を取っていたら返す。
pub fn hand_back(hwnd: isize, before: HWND) {
    let hwnd = hwnd as HWND;
    if before.is_null() || before == hwnd {
        return;
    }
    unsafe {
        if GetForegroundWindow() == hwnd {
            SetForegroundWindow(before);
        }
        // 常に手前の窓の後ろに置くと、こちらまで常に手前になる。
        if GetWindowLongW(before, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST == 0 {
            SetWindowPos(
                hwnd,
                before,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

/// 最小化されていて、元に戻すと最大化になる。
pub fn restores_to_maximized(hwnd: isize) -> bool {
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    let read = unsafe { GetWindowPlacement(hwnd as HWND, &mut placement) } != 0;
    read && placement.flags & WPF_RESTORETOMAXIMIZED != 0
}

/// 利用者の操作で起動する `process` に、前面に出る権利を渡す。
pub fn allow(process: u32) {
    unsafe { AllowSetForegroundWindow(process) };
}
