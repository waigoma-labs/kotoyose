//! 1 人に 1 つだけ動かす。ほかのセッション (リモートデスクトップなど) からも見えるように、状態のフォルダの
//! ファイルのロックで決める。終了の依頼は名前付きのイベントで受ける。
use std::{
    fs::{self, File, TryLockError},
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::null,
    time::{Duration, Instant},
};

use kotoyose_tray::windows::wide;
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::Threading::{
        CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, OpenProcess, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW, SetEvent,
        TerminateProcess, WaitForSingleObject,
    },
};

use crate::install::HOST_FILE;

const LOCK_FILE: &str = "host.lock";
const PID_FILE: &str = "host.pid";
const POLL: Duration = Duration::from_millis(100);
/// 見張り役が、サーバーの片付けを待つ長さ ([`crate::server::STOP_LIMIT`]) より長くする。
const QUIT_LIMIT: Duration = Duration::from_secs(25);
const KILL_LIMIT: Duration = Duration::from_secs(5);

/// 動いている間のロック。
pub struct Instance {
    _lock: File,
}

impl Instance {
    /// ほかに動いていれば `None`。
    pub fn acquire(home: &Path) -> io::Result<Option<Self>> {
        fs::create_dir_all(home)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(home.join(LOCK_FILE))?;
        match lock.try_lock() {
            Ok(()) => {
                fs::write(home.join(PID_FILE), std::process::id().to_string())?;
                Ok(Some(Self { _lock: lock }))
            }
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    pub fn acquire_within(home: &Path, limit: Duration) -> io::Result<Option<Self>> {
        let until = Instant::now() + limit;
        loop {
            let found = Self::acquire(home)?;
            if found.is_some() || Instant::now() >= until {
                return Ok(found);
            }
            std::thread::sleep(POLL);
        }
    }
}

/// 動いているか。ロックを取らずに確かめる (起動の途中のものと取り合わない)。
pub fn is_running(home: &Path) -> io::Result<bool> {
    let lock = match File::options().write(true).open(home.join(LOCK_FILE)) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    match lock.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// 終了の依頼を受けるイベント。
pub struct QuitRequest(OwnedHandle);

impl QuitRequest {
    pub fn listen(home: &Path) -> io::Result<Self> {
        // SAFETY: 名前は NUL で終わり、属性は無い (自分のユーザーと SYSTEM だけが使える既定の権限)。
        let event = unsafe { CreateEventW(null(), 0, 0, event_name(home).as_ptr()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `CreateEventW` が返した、自分が所有するハンドル。
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(event) }))
    }

    /// 依頼が来るまで待つ。待てなくなったら `false`。
    pub fn wait(&self) -> bool {
        // SAFETY: ハンドルは `self` が持っていて有効。
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), INFINITE) == WAIT_OBJECT_0 }
    }
}

fn event_name(home: &Path) -> Vec<u16> {
    // 状態のフォルダごとに 1 つ。パスには `\` があり、そのままでは名前に使えない (FNV-1a)。
    let hash = home
        .to_string_lossy()
        .to_lowercase()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        });
    wide(format!(r"Global\KotoyoseHost-{hash:016x}-quit"))
}

fn ask_to_quit(home: &Path) -> bool {
    // SAFETY: 名前は NUL で終わる。返ったハンドルはここで所有する。
    unsafe {
        let event = OpenEventW(EVENT_MODIFY_STATE, 0, event_name(home).as_ptr());
        if event.is_null() {
            return false;
        }
        SetEvent(OwnedHandle::from_raw_handle(event).as_raw_handle()) != 0
    }
}

/// 動いているものを終わらせ、終わるまで待つ。返事が無ければ止める。終わったら `true`。
pub fn quit(home: &Path) -> io::Result<bool> {
    let until = Instant::now() + QUIT_LIMIT;
    let mut asked = false;
    while Instant::now() < until {
        if !is_running(home)? {
            return Ok(true);
        }
        // 起動の途中なら、イベントはまだ無いことがある。
        asked = asked || ask_to_quit(home);
        std::thread::sleep(POLL);
    }
    terminate(home)?;
    let until = Instant::now() + KILL_LIMIT;
    while Instant::now() < until {
        if !is_running(home)? {
            return Ok(true);
        }
        std::thread::sleep(POLL);
    }
    Ok(false)
}

/// 記録した番号が見張り役のものと確かめてから止める。サーバーは、見張り役の Job と一緒に終わる。
fn terminate(home: &Path) -> io::Result<()> {
    let Ok(pid) = fs::read_to_string(home.join(PID_FILE))?
        .trim()
        .parse::<u32>()
    else {
        return Ok(());
    };
    // SAFETY: 確認と停止は同じハンドルで行うので、番号が使い回されても別のものは止めない。
    unsafe {
        let process = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
            0,
            pid,
        );
        if process.is_null() {
            return Ok(());
        }
        let process = OwnedHandle::from_raw_handle(process);
        let mut path = [0u16; 4096];
        let mut size = path.len() as u32;
        if QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            path.as_mut_ptr(),
            &mut size,
        ) != 0
        {
            let path = String::from_utf16_lossy(&path[..size as usize]).to_lowercase();
            if path.ends_with(&format!(r"\{HOST_FILE}")) {
                TerminateProcess(process.as_raw_handle(), 1);
            }
        }
    }
    Ok(())
}
