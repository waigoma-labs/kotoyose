//! コマンドのプロセスの起動と、プロセスツリーごとの停止。Unix と Windows でここだけが違う。
//!
//! - Unix: `/bin/sh -c`。プロセスグループの先頭にして、`SIGKILL` をグループへ送る。Linux では続けて、環境に付けた印
//!   (`COMMAND_ID_ENV`) でグループの外へ移ったもの (`timeout`・`setsid` など) を探して止める。
//! - Windows: `powershell.exe` を Job Object に入れて動かす (`kotoyose_runtime::windows_process`。Host と同じもの)。
//!
//! 環境は `safe_env` (必要な OS の変数だけ) で、stdin は無し。stdout と stderr は 1 本のパイプへ向ける。
use anyhow::{Context, Result};
use std::path::Path;
use tokio::process::Child;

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

#[cfg(unix)]
mod imp {
    use super::*;
    use kotoyose_runtime::{
        isolation::{COMMAND_ID_ENV, safe_env},
        marked::kill_marked,
    };
    use std::process::Stdio;
    use tokio::{io::AsyncReadExt, net::unix::pipe::Receiver, process::Command};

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
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script])
            .current_dir(cwd)
            .env_clear()
            .envs(safe_env())
            .stdin(Stdio::null())
            .kill_on_drop(true)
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
    pub(in super::super) use kotoyose_runtime::windows_process::Reader;
    use kotoyose_runtime::windows_process::{self, Job};

    pub(in super::super) struct Tree(Job);

    pub(super) fn kill(tree: &Tree) {
        tree.0.kill();
    }

    pub(super) async fn sweep(_: &Tree) {}

    pub(super) fn spawn(script: &str, cwd: &Path) -> Result<Process> {
        let windows_process::Spawned { child, reader, job } =
            windows_process::spawn_powershell(script, cwd)
                .context("could not start powershell.exe")?;
        Ok(Process {
            child,
            reader,
            tree: Tree(job),
            shell: "powershell",
        })
    }
}
