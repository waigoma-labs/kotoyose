//! Child でバックグラウンドのコマンドを動かす実行器 (`command_start`)。frame の取り決めは `kotoyose_protocol::command`。
//!
//! - **cwd は turn の作業フォルダの中だけ**。作業フォルダ (`root`) が自分の policy の `workspace_roots` の内側か、
//!   cwd が `root` の内側か (`..`・symlink・junction を解いた実パスで) を、ここで確かめる。Host の検査は信用しない。
//! - 上限は Host の値に従う。時間を超えたらツリーごと止めて `timeout`。出力は `output_limit_bytes` までを一度に送れ
//!   (それ以降は 1 秒あたり `REFILL_BYTES_PER_SEC` の速さで補う)、追いつかない分は新しい末尾だけを取っておき、
//!   送れるようになったら印を添えて送る (欠けは `dropped_bytes`)。Host は末尾を保存するので、上限を過ぎても
//!   `command_status` の末尾は止まらない。
//! - 出力は伏せずに送る。伏せは Host の `Redactor`。
//! - 取消 (Host の `command_cancel`) や runner の終了でこの future が捨てられると、`Tree` の `Drop` がツリーごと止める。
mod process;

use super::{emit, turn_request::validate_cwd};
use crate::{frame::Frame, runner::Event, state::Policy};
use anyhow::{Context, Result, bail, ensure};
use kotoyose_protocol::command::{
    self, ERROR, EXIT, Exit, ExitStatus, MAX_COMMAND_BYTES, OUTPUT, OUTPUT_CHUNK_BYTES,
    OUTPUT_TAIL_KEEP_BYTES, Output, STATUS, StartRequest, State, Status,
};
use kotoyose_runtime::paths::simplified;
#[cfg(windows)]
use kotoyose_runtime::powershell;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};

/// 終了後に、パイプに残った出力を読み切るまで待つ上限。止めたツリーの外 (`setsid` したもの) がパイプを握っていても見切る。
const FLUSH_GRACE: Duration = Duration::from_millis(500);
/// Host から渡された時間の上限の天井 (Host の上限は 24 時間)。
const MAX_TIMEOUT: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// 出力を送る速さ (バイト/秒)。**Child 全体**の予算で、動いているコマンドの本数で割る。
/// Child と Host の間の共有の送信待ちを、コマンドの出力が埋めないようにする。
const REFILL_BYTES_PER_SEC: u64 = 512 * 1024;
/// 最初に一度に送れる量 (`output_limit_bytes` がこれより小さければそちら)。
const INITIAL_BURST_BYTES: u64 = 256 * 1024;
/// この Child で動いているコマンドの本数。補充の速さを分け合うために数える。
static RUNNING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// `RUNNING` に数える間だけ生きる印。
struct Running;

impl Running {
    fn new() -> Self {
        RUNNING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}
/// 取っておいた末尾を送れるか確かめる間隔。
const GATE_TICK: Duration = Duration::from_millis(500);
/// Host から渡された出力の上限の天井。
const MAX_OUTPUT_LIMIT: u64 = 64 * 1024 * 1024;
/// `command_start` を処理する。起動できなければ `command_error` を 1 つ返して終わる。
/// 起動できたら `command_status` を返し、終わりまで `command_output` を流して `command_exit` で閉じる。
pub(super) async fn run(
    sender: &mpsc::Sender<Event>,
    id: u32,
    policy: &Policy,
    payload: &Value,
) -> Result<()> {
    let request: StartRequest = match serde_json::from_value(payload.clone()) {
        Ok(request) => request,
        Err(_) => return emit(sender, error_frame(id, "invalid command_start request")).await,
    };
    // hello に出さない Child へ古い Host が送ってきた場合も、policy が許さなければ動かさない。
    if !policy.allows_background_commands() {
        return emit(
            sender,
            error_frame(id, "Background commands are turned off on this Child"),
        )
        .await;
    }
    let workdir = match prepare(policy, &request).await {
        Ok(workdir) => workdir,
        Err(error) => return emit(sender, error_frame(id, &error.to_string())).await,
    };
    let script = request.command.trim_end().to_owned();
    let process::Process {
        mut child,
        mut reader,
        tree,
        shell,
    } = match process::spawn(&script, &workdir) {
        Ok(process) => process,
        // 起動の失敗の理由 (パスなど) は Host に見せる文にしない。
        Err(error) => {
            tracing::warn!("background command could not start: {error:#}");
            return emit(sender, error_frame(id, &start_failure_message(&workdir))).await;
        }
    };
    emit(
        sender,
        Frame::new(
            id,
            STATUS,
            serde_json::to_value(Status {
                state: State::Started,
                cwd: workdir.to_string_lossy().into_owned(),
                shell: shell.to_owned(),
            })?,
        ),
    )
    .await?;
    let timeout =
        Duration::from_secs(request.timeout_seconds).clamp(Duration::from_secs(1), MAX_TIMEOUT);
    let deadline = Instant::now() + timeout;
    let _running = Running::new();
    let mut gate = Gate::new(
        request.output_limit_bytes.clamp(1, MAX_OUTPUT_LIMIT),
        Instant::now(),
        &RUNNING,
    );
    let mut ticker = tokio::time::interval(GATE_TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut reading = true;
    let end = loop {
        tokio::select! {
            status = child.wait() => break End::Exited(status),
            () = tokio::time::sleep_until(deadline) => break End::Timeout,
            chunk = reader.next(), if reading => match chunk {
                Some(data) => send_live(sender, id, &gate.push(Instant::now(), &data)).await?,
                None => reading = false,
            },
            // 出力が止まっても、取っておいた新しい末尾は送れるようになったら送る。
            _ = ticker.tick(), if gate.has_tail() => {
                send_live(sender, id, &gate.tick(Instant::now())).await?;
            }
        }
    };
    // どの終わり方でも、背景に残したプロセスも止める。
    tree.kill();
    if !matches!(end, End::Exited(_)) {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    tree.sweep().await;
    if reading {
        let mut pending = Vec::new();
        let _ = tokio::time::timeout(FLUSH_GRACE, async {
            while let Some(data) = reader.next().await {
                pending.push(data);
            }
        })
        .await;
        for data in pending {
            send_live(sender, id, &gate.push(Instant::now(), &data)).await?;
        }
    }
    let (tail, dropped_bytes) = gate.finish();
    send_live(sender, id, &tail).await?;
    let exit = match end {
        End::Exited(Ok(status)) => {
            let (exit_code, signal) = process::exit_parts(status);
            Exit {
                status: ExitStatus::Exited,
                exit_code,
                signal,
                dropped_bytes,
                reason: None,
            }
        }
        // 終わり方を確かめられなかった。生きているか分からないので「失われた」にする。
        End::Exited(Err(_)) => Exit {
            status: ExitStatus::Lost,
            exit_code: None,
            signal: None,
            dropped_bytes,
            reason: None,
        },
        End::Timeout => Exit {
            status: ExitStatus::Timeout,
            exit_code: None,
            signal: None,
            dropped_bytes,
            reason: None,
        },
    };
    emit(sender, Frame::new(id, EXIT, serde_json::to_value(exit)?)).await
}

enum End {
    Exited(std::io::Result<std::process::ExitStatus>),
    Timeout,
}

fn error_frame(id: u32, message: &str) -> Frame {
    Frame::new(
        id,
        ERROR,
        json!(command::Error {
            message: message.to_owned()
        }),
    )
}

/// 起動できなかったときに Host へ返す文。ネットワーク (UNC) のフォルダは、シェルの作業フォルダにできないことがあるので、
/// そう分かる形で伝える (パスそのものは載せない)。
pub(super) fn start_failure_message(workdir: &Path) -> String {
    if workdir.to_string_lossy().starts_with(r"\\") {
        "The command could not be started: a network (UNC) folder cannot be used as the working folder; \
         use a folder under a drive letter"
            .to_owned()
    } else {
        "The command could not be started".to_owned()
    }
}

/// 出力を `OUTPUT_CHUNK_BYTES` ずつの frame にして送る。
async fn send_live(sender: &mpsc::Sender<Event>, id: u32, data: &[u8]) -> Result<()> {
    for chunk in data.chunks(OUTPUT_CHUNK_BYTES) {
        emit(
            sender,
            Frame::new(id, OUTPUT, serde_json::to_value(Output::new(chunk))?),
        )
        .await?;
    }
    Ok(())
}

/// 要求を検査し、動かす cwd (実パス) を返す。
async fn prepare(policy: &Policy, request: &StartRequest) -> Result<PathBuf> {
    ensure!(!request.command.trim().is_empty(), "command is required");
    ensure!(
        request.command.len() <= MAX_COMMAND_BYTES,
        "command is too long (at most {MAX_COMMAND_BYTES} bytes)"
    );
    #[cfg(windows)]
    ensure!(
        powershell::fits(&request.command),
        "This command is too long for a Windows Child (at most about {} characters, fewer with emoji); put a longer one in a script file",
        powershell::ABOUT_MAX_CHARS
    );
    ensure!(
        request.root.chars().all(|c| c != '\0')
            && request
                .cwd
                .iter()
                .flat_map(|c| c.chars())
                .all(|c| c != '\0'),
        "cwd must be an existing folder inside the conversation's working folder"
    );
    let roots = policy.workspace_roots.clone();
    let (root, cwd) = (request.root.clone(), request.cwd.clone());
    // 実パスへの解決はファイルシステムに触れるので、blocking pool で行う。
    tokio::task::spawn_blocking(move || resolve_workdir(&roots, &root, cwd.as_deref()))
        .await
        .context("folder check failed")?
}

/// 作業フォルダ `root` を自分の `workspace_roots` の内側と確かめ、`cwd` (`root` の内側) の実パスを返す。
/// 実パスで比べるので、`..`・symlink・junction で出るものは断る。
pub(super) fn resolve_workdir(
    workspace_roots: &[PathBuf],
    root: &str,
    cwd: Option<&str>,
) -> Result<PathBuf> {
    let root_path = Path::new(root);
    if !root_path.is_absolute() {
        bail!("the conversation's working folder must be an absolute path");
    }
    let root = validate_cwd(root_path, workspace_roots).map_err(|_| {
        anyhow::anyhow!(
            "the conversation's working folder is not inside this Child's workspace folders"
        )
    })?;
    let target = match cwd.map(str::trim).filter(|path| !path.is_empty()) {
        None => root.clone(),
        Some(path) if Path::new(path).is_absolute() => PathBuf::from(path),
        Some(path) => root.join(path),
    };
    let actual = validate_cwd(&target, std::slice::from_ref(&root)).map_err(|_| {
        anyhow::anyhow!("cwd must be an existing folder inside the conversation's working folder")
    })?;
    Ok(simplified(actual))
}

/// 出力の送る量を絞る。最初は `limit` (最大 `INITIAL_BURST_BYTES`) バイトまで一度に送れ、使い切ったあとは
/// `REFILL_BYTES_PER_SEC` を動いているコマンドの本数で割った速さで補う。
/// 送れない分は、新しい末尾 `OUTPUT_TAIL_KEEP_BYTES` だけ取っておき、送れるようになったら (欠けの印を添えて) 送る。
/// 古い分から捨てるので、上限を過ぎても Host が見る末尾は止まらない。
pub(super) struct Gate {
    /// 動いているコマンドの本数 (補充の速さを分け合う)。
    running: &'static std::sync::atomic::AtomicUsize,
    capacity: u64,
    tokens: u64,
    refilled: Instant,
    tail: VecDeque<u8>,
    /// 前に送ってから捨てたバイト数 (印に書く)。
    gap: u64,
    /// 捨てた合計のバイト数。
    dropped: u64,
}

impl Gate {
    pub(super) fn new(
        limit: u64,
        now: Instant,
        running: &'static std::sync::atomic::AtomicUsize,
    ) -> Self {
        Self {
            running,
            // 溜められる量は、取っておく末尾を一度に送れる大きさ程度にする (使わずに溜めて、あとで一気に送らない)。
            capacity: OUTPUT_TAIL_KEEP_BYTES as u64 + 1024,
            tokens: limit.min(INITIAL_BURST_BYTES),
            refilled: now,
            tail: VecDeque::new(),
            gap: 0,
            dropped: 0,
        }
    }

    fn refill(&mut self, now: Instant) {
        let share = REFILL_BYTES_PER_SEC
            / (self
                .running
                .load(std::sync::atomic::Ordering::SeqCst)
                .max(1) as u64);
        let add =
            u128::from(share) * now.saturating_duration_since(self.refilled).as_millis() / 1000;
        if add > 0 {
            self.tokens = self
                .tokens
                .saturating_add(u64::try_from(add).unwrap_or(u64::MAX))
                .min(self.capacity);
            self.refilled = now;
        }
    }

    /// 取っておいた分があるか。
    pub(super) fn has_tail(&self) -> bool {
        !self.tail.is_empty()
    }

    /// 出力を受ける。今すぐ送ってよい分を返す。
    pub(super) fn push(&mut self, now: Instant, data: &[u8]) -> Vec<u8> {
        self.refill(now);
        let mut out = Vec::new();
        let mut rest = data;
        // 取っておいた分があるときは順序を守るため、新しい分も後ろへ回す。
        if self.tail.is_empty() {
            let take = usize::try_from(self.tokens)
                .unwrap_or(usize::MAX)
                .min(data.len());
            out.extend_from_slice(&data[..take]);
            self.tokens -= take as u64;
            rest = &data[take..];
        }
        if !rest.is_empty() {
            self.tail.extend(rest);
            if self.tail.len() > OUTPUT_TAIL_KEEP_BYTES {
                let over = self.tail.len() - OUTPUT_TAIL_KEEP_BYTES;
                self.tail.drain(..over);
                self.gap += over as u64;
                self.dropped += over as u64;
            }
        }
        out.extend(self.flush(false));
        out
    }

    /// 時間が進んだので、取っておいた分を送れるなら返す。
    pub(super) fn tick(&mut self, now: Instant) -> Vec<u8> {
        self.refill(now);
        self.flush(false)
    }

    /// 取っておいた分を (補充が足りるときだけ。`force` なら必ず) 欠けの印を添えて返す。
    fn flush(&mut self, force: bool) -> Vec<u8> {
        if self.tail.is_empty() || !(force || self.tokens >= self.tail.len() as u64) {
            return Vec::new();
        }
        let mut out = Vec::new();
        if self.gap > 0 {
            out.extend_from_slice(
                format!(
                    "\n[... {} bytes omitted: the output was faster than the Child sends it; the latest part follows ...]\n",
                    self.gap
                )
                .as_bytes(),
            );
            self.gap = 0;
        }
        self.tokens = self.tokens.saturating_sub(self.tail.len() as u64);
        out.extend(self.tail.drain(..));
        out
    }

    /// 終わりに送る分 (取っておいた末尾。欠けがあれば印を添える) と、送らなかったバイト数。
    pub(super) fn finish(mut self) -> (Vec<u8>, u64) {
        (self.flush(true), self.dropped)
    }
}

#[cfg(test)]
#[path = "commands_tests.rs"]
mod tests;
