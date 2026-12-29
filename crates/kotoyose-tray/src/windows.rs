//! Windows の、アイコン・ダイアログ・メッセージの受け取り。
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::{null, null_mut},
    sync::{Arc, mpsc},
};

use tray_icon::{BadIcon, Icon};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, WAIT_FAILED, WAIT_OBJECT_0},
    System::{
        Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize},
        Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW},
        Threading::{CreateEventW, SetEvent},
    },
    UI::{
        Shell::ShellExecuteW,
        WindowsAndMessaging::{
            DispatchMessageW, GetSystemMetrics, MB_SETFOREGROUND, MSG, MWMO_INPUTAVAILABLE,
            MessageBoxW, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
            SM_CXSMICON, SW_SHOWNORMAL, TranslateMessage, WM_QUIT,
        },
    },
};

use crate::mark;

/// Win32 に渡す、NUL で終わる UTF-16。
pub fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

/// インストーラーの記録がある `HKCU` のキー。Host と Child で同じ (`setup.nsi` の `ARP`)。
pub const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\KotoyoseChild";

/// `HKCU` の文字列の値。無いとき、空のとき、長すぎるときは `None`。
pub fn read_text(key: &str, name: &str) -> Option<OsString> {
    let mut value = [0u16; 1024];
    let mut size = size_of_val(&value) as u32;
    // SAFETY: 文字列は NUL で終わり、`value` は `size` バイトの書き込み先。
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut size,
        )
    };
    (status == ERROR_SUCCESS && size > 2)
        .then(|| OsString::from_wide(&value[..size as usize / 2 - 1]))
}

/// ほかのスレッドから、メッセージを処理しているスレッドへの受け渡し。
pub struct Mailbox<T> {
    signal: Arc<OwnedHandle>,
    sender: mpsc::Sender<T>,
}

impl<T> Clone for Mailbox<T> {
    fn clone(&self) -> Self {
        Self {
            signal: self.signal.clone(),
            sender: self.sender.clone(),
        }
    }
}

/// [`Mailbox`] の受け取り側。
pub struct Inbox<T> {
    signal: Arc<OwnedHandle>,
    receiver: mpsc::Receiver<T>,
}

impl<T> Mailbox<T> {
    pub fn new() -> io::Result<(Self, Inbox<T>)> {
        // SAFETY: 名前も属性も無い、自動で戻るイベントを作る。
        let event = unsafe { CreateEventW(null(), 0, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `CreateEventW` が返した、自分が所有するハンドル。
        let signal = Arc::new(unsafe { OwnedHandle::from_raw_handle(event) });
        let (sender, receiver) = mpsc::channel();
        let inbox = Inbox {
            signal: signal.clone(),
            receiver,
        };
        Ok((Self { signal, sender }, inbox))
    }

    pub fn post(&self, event: T) {
        if self.sender.send(event).is_ok() {
            // SAFETY: `signal` は `self` が持っていて有効。
            unsafe { SetEvent(self.signal.as_raw_handle()) };
        }
    }
}

impl<T> Inbox<T> {
    /// 窓のメッセージを処理しながら、届いたものを `handle` に渡す。`handle` が `false` を返すか、終了のメッセージが
    /// 来たら戻る。
    pub fn pump(&self, mut handle: impl FnMut(T) -> bool) -> io::Result<()> {
        loop {
            // SAFETY: `signal` は `self` が持っていて有効。
            let result = unsafe {
                MsgWaitForMultipleObjectsEx(
                    1,
                    &self.signal.as_raw_handle(),
                    u32::MAX,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };
            if result == WAIT_FAILED {
                return Err(io::Error::last_os_error());
            }
            if result == WAIT_OBJECT_0 && !self.receiver.try_iter().all(&mut handle) {
                return Ok(());
            }
            let mut message = MSG::default();
            // SAFETY: `message` は書き込める構造体で、呼び出しの間生きている。
            while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                if message.message == WM_QUIT {
                    return Ok(());
                }
                // SAFETY: `PeekMessageW` が書いたメッセージ。
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
}

/// トレイのアイコン。Kotoyose のマークを、中央の点を `dot` の色にして描く。
pub fn symbol(dot: [u8; 4]) -> Result<Icon, BadIcon> {
    // 小さいアイコンの寸法は表示倍率で変わる (100% で 16、200% で 32)。その寸法で描き、縮小のにじみを避ける。
    // SAFETY: 引数は決まった番号だけ。
    let size = u32::try_from(unsafe { GetSystemMetrics(SM_CXSMICON) })
        .unwrap_or(16)
        .clamp(16, 64);
    let palette = if light_taskbar() {
        mark::ON_LIGHT
    } else {
        mark::ON_DARK
    };
    Icon::from_rgba(mark::render(size, palette, dot), size, size)
}

/// タスクバーが明るい配色か。読めなければ既定の暗い配色とみなす。
fn light_taskbar() -> bool {
    const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: 文字列は NUL で終わり、`value` は `size` バイトの書き込み先。
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(PERSONALIZE).as_ptr(),
            wide("SystemUsesLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    status == ERROR_SUCCESS && value != 0
}

/// 前に出るメッセージボックス。閉じるまで戻らない。
pub fn dialog(title: &str, text: &str, flags: u32) -> i32 {
    // SAFETY: 文字列は NUL で終わり、呼び出しの間生きている。
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(text).as_ptr(),
            wide(title).as_ptr(),
            flags | MB_SETFOREGROUND,
        )
    }
}

/// COM をこのスレッドで使えるようにする (落ちると戻す)。
pub struct Apartment(bool);

impl Apartment {
    pub fn enter() -> Self {
        // SAFETY: 予約の引数は null。
        let result = unsafe {
            CoInitializeEx(
                null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        Self(result >= 0)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: `enter` で成功した初期化と対になる。
            unsafe { CoUninitialize() };
        }
    }
}

/// URL・フォルダ・ファイルを、決められたアプリで開く。失敗は `ShellExecuteW` の番号。
pub fn shell_open(target: &OsStr) -> Result<(), isize> {
    let _apartment = Apartment::enter();
    // SAFETY: 文字列は NUL で終わり、呼び出しの間生きている。
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wide(target).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if result <= 32 { Err(result) } else { Ok(()) }
}
