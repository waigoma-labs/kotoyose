//! Windows のプロセスを Job Object に入れて動かす。Host と Child の、裏のコマンドとログインで使う。
//!
//! ジョブは `KILL_ON_JOB_CLOSE` なので、持ち主が突然終わっても、ハンドルが閉じて中の全プロセスが終わる。
//! コマンドは **中断した状態で起動** (`CREATE_SUSPENDED`) し、ジョブへ入れてから動かし始める。シェルが最初の命令を
//! 実行する前にジョブへ入るので、すぐに生まれる子孫もジョブの外へ出ない。
use crate::{isolation::safe_env, powershell};
use std::{
    io::{self, Read},
    os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    path::Path,
    process::Stdio,
    ptr::null,
};
use tokio::{
    process::{Child, Command},
    sync::mpsc,
};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject, TerminateJobObject,
        },
        Threading::{
            GetProcessIdOfThread, OpenThread, ResumeThread, SuspendThread,
            THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
        },
    },
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const CREATE_SUSPENDED: u32 = 0x0000_0004;
/// 出力を 1 度に読む大きさ。
const READ_BYTES: usize = kotoyose_protocol::command::OUTPUT_CHUNK_BYTES;

/// `KILL_ON_JOB_CLOSE` のジョブ。落ちる (ハンドルが閉じる) とジョブの全プロセスが終わる。
pub struct Job(OwnedHandle);

impl Job {
    pub fn new() -> io::Result<Self> {
        // SAFETY: 名前も属性も無いジョブを作る。
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `CreateJobObjectW` が返した、自分が所有するハンドル。
        let job = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `limits` は指定した情報クラスの構造体で、呼び出しの間生きている。
        let ok = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(job))
    }

    /// `process` をジョブに入れる。
    pub fn assign(&self, process: BorrowedHandle<'_>) -> io::Result<()> {
        // SAFETY: どちらも有効なハンドル。
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process.as_raw_handle()) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// 中の全プロセスを止める。止め済みでも害はない。
    pub fn kill(&self) {
        // SAFETY: ジョブのハンドルは `self` が持っていて有効。
        unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
    }
}

/// 読み口。パイプは同期なので、専用のスレッドが読んで渡す。ジョブが閉じるとパイプも閉じて EOF になる
/// (ジョブの外へ出るプロセスは作れない: `BREAKAWAY_OK` を許していない)。
pub struct Reader(mpsc::Receiver<Vec<u8>>);

impl Reader {
    /// 次の出力の断片。EOF か読めなくなったら `None`。
    pub async fn next(&mut self) -> Option<Vec<u8>> {
        self.0.recv().await
    }
}

/// 動かし始めたコマンドと、その出力 (stdout と stderr を 1 本にしたもの) の読み口。
pub struct Spawned {
    pub child: Child,
    pub reader: Reader,
    pub job: Job,
}

/// `script` を PowerShell で動かす。環境は `safe_env` (必要な OS の変数だけ) で、stdin は無し。
/// `cwd` は `paths::simplified` で直した形で渡す (`\\?\` の付いた形を cwd にできないプログラムがある)。
pub fn spawn_powershell(script: &str, cwd: &Path) -> io::Result<Spawned> {
    let job = Job::new()?;
    let (mut reader, writer) = io::pipe()?;
    let err = writer.try_clone()?;
    let mut cmd = Command::new("powershell.exe");
    cmd.args(powershell::arguments(script))
        .current_dir(cwd)
        .env_clear()
        .envs(safe_env())
        .stdin(Stdio::null())
        .stdout(Stdio::from(writer))
        .stderr(Stdio::from(err))
        .kill_on_drop(true)
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_SUSPENDED);
    let mut child = cmd.spawn()?;
    // 親が書き口を持ち続けると、コマンドが終わっても EOF にならない。
    drop(cmd);
    // 中断したまま、先にジョブへ入れる。そのあとで動かし始めるので、最初の命令が生む子孫もジョブに入る。
    let ended = || io::Error::other("the process ended before it started");
    let started = child
        .raw_handle()
        .ok_or_else(ended)
        .and_then(|handle| {
            // SAFETY: `child` が持っていて、まだ回収していないプロセスのハンドル。
            job.assign(unsafe { BorrowedHandle::borrow_raw(handle) })
        })
        .and_then(|()| resume_main_thread(child.id().ok_or_else(ended)?));
    if let Err(error) = started {
        let _ = child.start_kill();
        return Err(error);
    }
    let (sender, receiver) = mpsc::channel(8);
    std::thread::spawn(move || {
        let mut buffer = vec![0u8; READ_BYTES];
        while let Ok(count) = reader.read(&mut buffer) {
            if count == 0 || sender.blocking_send(buffer[..count].to_vec()).is_err() {
                break;
            }
        }
    });
    Ok(Spawned {
        child,
        reader: Reader(receiver),
        job,
    })
}

/// 中断して起動したプロセスの、最初のスレッドを動かし始める。中断中のプロセスにはスレッドが 1 つしかない
/// (標準のライブラリは起動時にスレッドのハンドルを手放すので、スレッドの一覧から探す)。
///
/// 持ち主のプロセスを確かめ (`GetProcessIdOfThread`)、`ResumeThread` が返す「前の中断回数」が 1 のものだけを
/// 動かし始めたことにする。0 (中断していなかった) や 2 以上 (まだ中断が残る) なら、元に戻して次を探し、
/// どれも合わなければ失敗にする。
fn resume_main_thread(pid: u32) -> std::io::Result<()> {
    // SAFETY: スレッドの一覧のスナップショット。返ったハンドルは自分が所有する。
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: 上で作った、自分が所有するハンドル。
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    // SAFETY: `entry` は `dwSize` を設定した構造体で、呼び出しの間生きている。
    let mut more = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == pid && resume_if_suspended_once(entry.th32ThreadID, pid) {
            return Ok(());
        }
        // SAFETY: 上と同じ。
        more = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) } != 0;
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "the main thread of the command was not found",
    ))
}

/// `pid` のスレッド `tid` が、中断 1 回だけの状態なら動かし始める。
fn resume_if_suspended_once(tid: u32, pid: u32) -> bool {
    // SAFETY: スレッド ID は一覧から得た値。開けなければ null。
    let thread = unsafe {
        OpenThread(
            THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
            0,
            tid,
        )
    };
    if thread.is_null() {
        return false;
    }
    // SAFETY: `OpenThread` が返した、自分が所有するハンドル。
    let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
    // SAFETY: 有効なスレッドのハンドル。
    if unsafe { GetProcessIdOfThread(thread.as_raw_handle()) } != pid {
        return false;
    }
    // SAFETY: 有効なスレッドのハンドル。
    match unsafe { ResumeThread(thread.as_raw_handle()) } {
        1 => true,
        // 中断していなかった (何も変わっていない)。
        0 | u32::MAX => false,
        // まだ中断が残っている。減らした分を戻す。
        _ => {
            // SAFETY: 有効なスレッドのハンドル。
            unsafe { SuspendThread(thread.as_raw_handle()) };
            false
        }
    }
}
