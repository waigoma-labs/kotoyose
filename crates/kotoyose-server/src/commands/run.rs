//! コマンドの起動と見張り。1 本のコマンドにつき 1 つの task が、終了・取消・時間切れ・drain を待つ。
//!
//! どの終わり方でも、最後にプロセスツリーごと止める (`Tree`)。OS ごとの違いは `imp` だけに置く。
//! - Unix: `sh -c`。プロセスグループごと止め、Linux では続けて環境にコマンドの印があるプロセスも止める
//!   (`kill_marked`)。グループから離れた背景のプロセス (`timeout`・`setsid`・デーモン化) も残らない。
//!   隔離していないコマンドが環境を消して起動したもの (`env -i`) は、グループから離れると残る。
//! - Windows: PowerShell。Job Object に入れ、ジョブごと止める (Child と同じ `kotoyose_runtime::windows_process`)。
use super::{Entry, RunPlace, Status, Stop};
use crate::work_gauge::WorkGuard;
pub(super) use imp::spawn;
use imp::{Reader, Tree};
use std::{path::Path, process::ExitStatus, sync::Arc, time::Duration};
use tokio::{process::Child, sync::watch, time::Instant};

/// 終了後に、パイプに残った出力を読み切るまで待つ上限。
/// 止められなかったプロセス (`env -i` でグループから離れたもの) がパイプを握っていても、ここで見切る。
const FLUSH_GRACE: Duration = Duration::from_millis(500);

/// 起動したコマンドと、その出力 (stdout と stderr を 1 本にしたもの) の読み口。
pub(super) struct Spawned {
    child: Child,
    reader: Reader,
    /// 見張りの task が動き出す前に捨てられても (runtime の停止など)、コマンドのプロセスを止める。
    tree: Tree,
}

impl Spawned {
    /// 最初のプロセス (Unix ではプロセスグループの先頭)。
    pub(super) fn pid(&self) -> Option<u32> {
        self.child.id()
    }
}

enum End {
    Exited(std::io::Result<ExitStatus>),
    Stopped(Stop),
    Timeout,
}

#[cfg(unix)]
mod imp {
    use super::*;
    use kotoyose_runtime::{
        isolation::{self, COMMAND_ID_ENV},
        marked::kill_marked,
    };
    use std::process::Stdio;
    use tokio::{io::AsyncReadExt, net::unix::pipe::Receiver};

    pub(super) struct Reader(Receiver);

    impl Reader {
        /// 次の出力の断片。EOF か読めなくなったら `None`。
        pub(super) async fn next(&mut self) -> Option<Vec<u8>> {
            let mut buffer = vec![0u8; 16 * 1024];
            match self.0.read(&mut buffer).await {
                Ok(0) | Err(_) => None,
                Ok(count) => {
                    buffer.truncate(count);
                    Some(buffer)
                }
            }
        }
    }

    /// 捨てられたとき (見張りの task の終わり・途中での破棄) に、プロセスグループと印のあるプロセスを止める。
    /// 止め終えたものは `None` にする。
    pub(super) struct Tree {
        pid: Option<u32>,
        id: Option<String>,
    }

    impl Tree {
        /// プロセスグループごと止める。
        pub(super) fn kill(&mut self) {
            isolation::kill_tree(self.pid.take());
        }

        /// グループから離れたものを、印で探して止める。`kill` の後に呼ぶ。
        pub(super) async fn sweep(&mut self) {
            let Some(id) = self.id.clone() else { return };
            if tokio::task::spawn_blocking(move || kill_marked(COMMAND_ID_ENV, &id))
                .await
                .is_ok()
            {
                self.id = None;
            }
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            self.kill();
            if let Some(id) = self.id.take() {
                kill_marked(COMMAND_ID_ENV, &id);
            }
        }
    }

    /// 起動する。`place` が隔離なら turn と同じ bwrap の中で動かす。tokio の実行中に呼ぶ。
    pub(in super::super) fn spawn(
        id: &str,
        command: &str,
        root: &Path,
        cwd: &Path,
        place: RunPlace,
    ) -> Result<Spawned, String> {
        let isolated = match place {
            RunPlace::Local => None,
            RunPlace::Isolated(surface) => Some(surface),
            // Child の上のコマンドは `remote.rs` が動かす。ここへは来ない (`Commands::start` が先に断る)。
            RunPlace::Child(_) => return Err("this command is for a Child".into()),
        };
        let (sender, reader) = tokio::net::unix::pipe::pipe().map_err(|error| error.to_string())?;
        let out = sender
            .into_blocking_fd()
            .map_err(|error| error.to_string())?;
        let err = out.try_clone().map_err(|error| error.to_string())?;
        let mut cmd = isolation::shell_command(command, root, cwd, isolated, id)
            .map_err(|error| error.to_string())?;
        // stdout と stderr は同じパイプの書き口。順序が保たれる。
        cmd.stdout(Stdio::from(out)).stderr(Stdio::from(err));
        let child = cmd.spawn().map_err(|error| error.to_string())?;
        // 親が書き口を持ち続けると、コマンドが終わっても EOF にならない。
        drop(cmd);
        let tree = Tree {
            pid: child.id(),
            id: Some(id.to_owned()),
        };
        Ok(Spawned {
            child,
            reader: Reader(reader),
            tree,
        })
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    pub(super) use kotoyose_runtime::windows_process::Reader;
    use kotoyose_runtime::{
        powershell,
        windows_process::{self, Job},
    };

    /// 落ちる (ハンドルが閉じる) とジョブの全プロセスが終わる。ジョブの外へは出られない。
    pub(super) struct Tree(Job);

    impl Tree {
        pub(super) fn kill(&mut self) {
            self.0.kill();
        }

        pub(super) async fn sweep(&mut self) {}
    }

    pub(in super::super) fn spawn(
        _: &str,
        command: &str,
        _: &Path,
        cwd: &Path,
        place: RunPlace,
    ) -> Result<Spawned, String> {
        match place {
            RunPlace::Local => {}
            RunPlace::Isolated(_) => return Err("sandboxed commands need a Linux Host".into()),
            RunPlace::Child(_) => return Err("this command is for a Child".into()),
        }
        if !powershell::fits(command) {
            return Err(format!(
                "it is too long for a Windows Host (at most about {} characters, fewer with emoji); put a longer one in a script file",
                powershell::ABOUT_MAX_CHARS
            ));
        }
        let windows_process::Spawned { child, reader, job } =
            windows_process::spawn_powershell(command, cwd).map_err(|error| error.to_string())?;
        Ok(Spawned {
            child,
            reader,
            tree: Tree(job),
        })
    }
}

/// コマンドを終わるまで見張り、状態を確定する。
pub(super) async fn supervise(
    entry: Arc<Entry>,
    work: WorkGuard,
    mut draining: watch::Receiver<bool>,
    spawned: Spawned,
    mut stop: watch::Receiver<Option<Stop>>,
) {
    let Spawned {
        mut child,
        mut reader,
        mut tree,
    } = spawned;
    let deadline = Instant::now() + entry.timeout;
    // 割り込みの更新 (drain) を待つ。`false` に戻る (更新を取りやめた) 間は何もしない。
    let mut watching = true;
    let mut reading = true;
    // 起動の前に drain が始まっていたら、すぐ止める。
    let drained = *draining.borrow_and_update();
    let end = loop {
        if drained {
            break End::Stopped(Stop::Lost);
        }
        tokio::select! {
            biased;
            changed = stop.changed() => match changed {
                Ok(()) => {
                    if let Some(reason) = *stop.borrow_and_update() {
                        break End::Stopped(reason);
                    }
                }
                // 取消の送り口が無くなった (起きない)。放っておくと空回りするので止める。
                Err(_) => break End::Stopped(Stop::Lost),
            },
            () = tokio::time::sleep_until(deadline) => break End::Timeout,
            changed = draining.changed(), if watching => match changed {
                Ok(()) => {
                    if *draining.borrow_and_update() {
                        break End::Stopped(Stop::Lost);
                    }
                }
                // 通知の元が無くなった (起きない)。以後は見ない。
                Err(_) => watching = false,
            },
            status = child.wait() => break End::Exited(status),
            chunk = reader.next(), if reading => match chunk {
                Some(data) => store(&entry, &data),
                None => reading = false,
            },
        }
    };
    // どの終わり方でもツリーごと止める。正常に終わっても、背景に残したプロセスは残さない。
    tree.kill();
    if !matches!(end, End::Exited(_)) {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    tree.sweep().await;
    if reading {
        // 止めたあとにパイプへ残っている分を読み切る。
        let _ = tokio::time::timeout(FLUSH_GRACE, async {
            while let Some(data) = reader.next().await {
                store(&entry, &data);
            }
        })
        .await;
    }
    let (status, code, signal) = match end {
        End::Exited(Ok(status)) => (Status::Exited, status.code(), signal_of(status)),
        // 終了を確かめられなかった。生きているか分からないので「失われた」にする。
        End::Exited(Err(_)) => (Status::Lost, None, None),
        End::Stopped(Stop::Cancelled | Stop::User) => (Status::Killed, None, None),
        End::Stopped(Stop::Lost) => (Status::Lost, None, None),
        End::Timeout => (Status::Timeout, None, None),
    };
    entry.finish(status, code, signal).await;
    // 終わりを確定してから `WorkGuard` を手放す (更新はそのあとに進める)。
    drop(work);
}

fn store(entry: &Entry, data: &[u8]) {
    if let Err(error) = entry.output.write(data) {
        // 保存できなくても、読み捨てて続ける (止めるとコマンドがパイプで詰まる)。
        tracing::warn!(command = %entry.id, %error, "could not store the command output");
    }
}

#[cfg(unix)]
fn signal_of(status: ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(windows)]
fn signal_of(_: ExitStatus) -> Option<i32> {
    None
}
