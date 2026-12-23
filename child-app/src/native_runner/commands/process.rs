//! コマンドのプロセスの起動と、プロセスツリーごとの停止。Unix と Windows でここだけが違う。
//!
//! - Unix: `/bin/sh -c`。プロセスグループの先頭にして、`SIGKILL` をグループへ送る。Linux では続けて、環境に付けた印
//!   (`COMMAND_ID_ENV`) でグループの外へ移ったもの (`timeout`・`setsid` など) を探して止める。
//! - Windows: `powershell.exe` (`-EncodedCommand`)。Job Object (`KILL_ON_JOB_CLOSE`) に入れ、ジョブごと止める。
//!   Child の runner が突然終わっても、ハンドルが閉じてジョブの全プロセスが終わる。
//!   **中断した状態で起動** (`CREATE_SUSPENDED`) し、ジョブへ入れてから動かし始める。シェルが最初の命令を実行する前に
//!   ジョブへ入るので、すぐに生まれる子孫もジョブの外へ出ない。
//!
//! 環境は `safe_env` (必要な OS の変数だけ) で、stdin は無し。stdout と stderr は 1 本のパイプへ向ける。
use anyhow::{Context, Result};
use kotoyose_runtime::isolation::safe_env;
use std::{path::Path, process::Stdio};
use tokio::process::{Child, Command};

pub(super) struct Process {
    pub(super) child: Child,
    pub(super) reader: Reader,
    /// 見張りの future が捨てられても (取消・runner の終了)、プロセスツリーを止める。
    pub(super) tree: Tree,
    pub(super) shell: &'static str,
}

pub(super) fn spawn(script: &str, cwd: &Path) -> Result<Process> {
    imp::spawn(script, cwd)
}

pub(super) use imp::{Reader, Tree};

impl Tree {
    /// ツリー全体を止める (ジョブ / プロセスグループ)。止め済みでも害はない。
    pub(super) fn kill(&self) {
        imp::kill(self);
    }

    /// ツリーの外へ移ったプロセスも止める。`kill` の後に呼ぶ。Windows はジョブから出られないので、何もしない。
    pub(super) async fn sweep(&self) {
        imp::sweep(self).await;
    }
}

/// 終了コードとシグナル番号。
pub(super) fn exit_parts(status: std::process::ExitStatus) -> (Option<i32>, Option<i32>) {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        (status.code(), status.signal())
    }
    #[cfg(not(unix))]
    {
        (status.code(), None)
    }
}

fn base_command(program: &str, cwd: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(cwd)
        .env_clear()
        .envs(safe_env())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    cmd
}

#[cfg(unix)]
mod imp {
    use super::*;
    use kotoyose_runtime::{isolation::COMMAND_ID_ENV, marked::kill_marked};
    use tokio::{io::AsyncReadExt, net::unix::pipe::Receiver};

    pub(in super::super) struct Reader(Receiver);

    impl Reader {
        /// 次の出力の断片。EOF か読めなくなったら `None`。
        pub(in super::super) async fn next(&mut self) -> Option<Vec<u8>> {
            let mut buffer = vec![0u8; kotoyose_protocol::command::OUTPUT_CHUNK_BYTES];
            match self.0.read(&mut buffer).await {
                Ok(0) | Err(_) => None,
                Ok(count) => {
                    buffer.truncate(count);
                    Some(buffer)
                }
            }
        }
    }

    /// プロセスグループの先頭。落ちたらグループごと `SIGKILL`。
    /// 一度止めたら、もう送らない (先頭が回収されたあとの pid は、別のプロセスに再利用されうる)。
    pub(in super::super) struct Tree {
        pgid: Option<u32>,
        killed: std::sync::atomic::AtomicBool,
        /// 環境に付けた印の値 (このコマンドだけの乱数)。
        marker: String,
        swept: std::sync::atomic::AtomicBool,
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            kill(self);
            if !self.swept.load(std::sync::atomic::Ordering::SeqCst) {
                // runner の終了でも済ませられるよう、ここで終わるまで待つ。
                kill_marked(COMMAND_ID_ENV, &self.marker);
            }
        }
    }

    pub(super) async fn sweep(tree: &Tree) {
        let marker = tree.marker.clone();
        if tokio::task::spawn_blocking(move || kill_marked(COMMAND_ID_ENV, &marker))
            .await
            .is_ok()
        {
            tree.swept.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    pub(super) fn kill(tree: &Tree) {
        if tree.killed.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        if let Some(pid) = tree.pgid
            && let Ok(pid) = i32::try_from(pid)
            && pid > 1
        {
            // SAFETY: 負の pid はプロセスグループへの送信。自分のグループ (pid > 1 の子) だけに送る。
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
    }

    pub(super) fn spawn(script: &str, cwd: &Path) -> Result<Process> {
        let (sender, receiver) =
            tokio::net::unix::pipe::pipe().context("could not create a pipe")?;
        let out = sender
            .into_blocking_fd()
            .context("could not create a pipe")?;
        let err = out.try_clone().context("could not create a pipe")?;
        let mut id = [0u8; 16];
        getrandom::fill(&mut id)
            .map_err(|error| anyhow::anyhow!("could not create a command id: {error}"))?;
        let marker: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
        let mut cmd = base_command("/bin/sh", cwd);
        cmd.args(["-c", script])
            .env(COMMAND_ID_ENV, &marker)
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .process_group(0);
        let child = cmd.spawn().context("could not start /bin/sh")?;
        // 親が書き口を持ち続けると、コマンドが終わっても EOF にならない。
        drop(cmd);
        let tree = Tree {
            pgid: child.id(),
            killed: std::sync::atomic::AtomicBool::new(false),
            marker,
            swept: std::sync::atomic::AtomicBool::new(false),
        };
        Ok(Process {
            child,
            reader: Reader(receiver),
            tree,
            shell: "sh",
        })
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::{
        io::Read,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        ptr::null,
    };
    use tokio::sync::mpsc;
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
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

    /// 読み口。パイプは同期なので、専用のスレッドが読んで渡す。ジョブが閉じるとパイプも閉じて EOF になる
    /// (ジョブの外へ出るプロセスは作れない: `BREAKAWAY_OK` を許していない)。
    pub(in super::super) struct Reader(mpsc::Receiver<Vec<u8>>);

    impl Reader {
        pub(in super::super) async fn next(&mut self) -> Option<Vec<u8>> {
            self.0.recv().await
        }
    }

    /// `KILL_ON_JOB_CLOSE` のジョブ。落ちる (ハンドルが閉じる) とジョブの全プロセスが終わる。
    pub(in super::super) struct Tree(OwnedHandle);

    pub(super) fn kill(tree: &Tree) {
        // SAFETY: ジョブのハンドルは `Tree` が持っていて有効。
        unsafe { TerminateJobObject(tree.0.as_raw_handle(), 1) };
    }

    pub(super) async fn sweep(_: &Tree) {}

    fn job() -> std::io::Result<OwnedHandle> {
        // SAFETY: 名前も属性も無いジョブを作る。
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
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
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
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
            if entry.th32OwnerProcessID == pid && resume_if_suspended_once(entry.th32ThreadID, pid)
            {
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

    pub(super) fn spawn(script: &str, cwd: &Path) -> Result<Process> {
        let job = job().context("could not create a job object")?;
        let (mut reader, writer) = std::io::pipe().context("could not create a pipe")?;
        let err = writer.try_clone().context("could not create a pipe")?;
        let mut cmd = base_command("powershell.exe", cwd);
        cmd.args(super::super::powershell_arguments(script))
            .stdout(Stdio::from(writer))
            .stderr(Stdio::from(err))
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_SUSPENDED);
        let mut child = cmd.spawn().context("could not start powershell.exe")?;
        drop(cmd);
        // 中断したまま、先にジョブへ入れる。そのあとで動かし始めるので、最初の命令が生む子孫もジョブに入る。
        let assigned = child.raw_handle().is_some_and(|handle| {
            // SAFETY: どちらも有効なハンドル。
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), handle) != 0 }
        });
        if !assigned {
            let _ = child.start_kill();
            anyhow::bail!("could not put the command into a job object");
        }
        if let Err(error) = child
            .id()
            .context("the process ended before it started")
            .and_then(|pid| resume_main_thread(pid).context("could not resume the command"))
        {
            let _ = child.start_kill();
            return Err(error);
        }
        let (sender, receiver) = mpsc::channel(8);
        std::thread::spawn(move || {
            let mut buffer = vec![0u8; kotoyose_protocol::command::OUTPUT_CHUNK_BYTES];
            while let Ok(count) = reader.read(&mut buffer) {
                if count == 0 || sender.blocking_send(buffer[..count].to_vec()).is_err() {
                    break;
                }
            }
        });
        Ok(Process {
            child,
            reader: Reader(receiver),
            tree: Tree(job),
            shell: "powershell",
        })
    }
}
