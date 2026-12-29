use std::{cell::Cell, collections::HashMap, path::Path, rc::Rc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use kotoyose_protocol::{app_update_remote as update_remote, file_transfer::MAX_DOWNLOADS};
use serde_json::json;
use tokio::{
    sync::{Notify, oneshot, watch},
    task::JoinHandle,
    time::{Instant, sleep_until, timeout},
};
use tokio_tungstenite::tungstenite::Message;

use crate::{
    control::{self, Changes, Control},
    frame::{Frame, MAX_STREAM, Operation, write_timeout},
    link::{self, Socket},
    local_log::{self, Event as LogEvent},
    native_runner::file_receive::{FileStore, TransferId},
    outbox::Outbox,
    runner::{self, Event, Phase, Runner},
    update,
};

/// 同時に受け付ける turn の数。
const TURN_LIMIT: usize = 32;
/// turn 以外 (状態の確認、フォルダの一覧、ファイル、コマンドなど) で同時に受け付ける数。turn とは別に数え、
/// 細かい要求が溜まっても turn を断らない。
const REQUEST_LIMIT: usize = 32;
/// 1 つの Child で同時に動かすバックグラウンドのコマンドの数。ほかの要求と共有の `REQUEST_LIMIT` を埋めないための上限。
const COMMAND_LIMIT: usize = 8;
/// コマンドの出力 frame が、Host への送信待ちに占めてよい合計 (全コマンドで)。共有の送信待ち (8 MiB) の一部に留め、
/// turn などの frame が必ず入るようにする。超える出力は捨て、終わりの `dropped_bytes` に数える。
const COMMAND_OUTPUT_QUEUE_BYTES: usize = 1024 * 1024;
/// policy の適用・provider の更新・app の更新が待つあいだ、動いているコマンドを待つ長さ。超えたら `lost` で止める。
const COMMAND_CHANGE_GRACE: Duration = Duration::from_secs(30);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);
const PARTIAL_LIMIT: usize = 16 * 1024;

struct Work {
    operation: Operation,
    cancel_by: Option<Instant>,
    terminal: bool,
    /// 送信待ちが満ちて捨てた、コマンドの出力のバイト数 (終わりの frame に足す)。
    lost_output: u64,
    partial: String,
    partial_full: bool,
    /// 受け取り中の添付ファイルの id。この stream が取り消し・失敗になったら、受け取りもやめる。
    upload: Option<String>,
}

impl Work {
    fn new(operation: Operation) -> Self {
        Self {
            operation,
            cancel_by: None,
            terminal: false,
            lost_output: 0,
            partial: String::new(),
            partial_full: false,
            upload: None,
        }
    }

    fn remember_delta(&mut self, frame: &Frame) {
        if self.partial_full {
            return;
        }
        if let Some(text) = frame
            .payload()
            .ok()
            .as_ref()
            .and_then(|p| p["text"].as_str())
        {
            let limit = (PARTIAL_LIMIT - self.partial.len()).min(text.len());
            self.partial_full = limit < text.len() || self.partial.len() + limit == PARTIAL_LIMIT;
            self.partial
                .push_str(&text[..text.floor_char_boundary(limit)]);
        }
    }
}

struct Mux<'a> {
    files: std::sync::Arc<FileStore>,
    auth_failures: std::sync::Arc<crate::native_runner::auth_failures::AuthFailures>,
    home: &'a Path,
    host_fingerprint: &'a str,
    idle_time: Duration,
    idle_at: Option<Instant>,
    applying_policy: bool,
    refreshing_components: bool,
    saving_policy: bool,
    draining_update: bool,
    /// 適用や更新が長いコマンドを待ち始めた時刻から数えた、コマンドを止める時刻。
    commands_stop_at: Option<Instant>,
    reload_idle: bool,
    monitor: bool,
    work: HashMap<u32, Work>,
    runner: Option<Runner>,
    closing: Option<JoinHandle<()>>,
    pipe: Outbox,
    host: Outbox,
    delegation: Option<crate::delegation_relay::Link>,
}

impl<'a> Mux<'a> {
    fn new(home: &'a Path, idle_time: Duration) -> Self {
        let host = Outbox::default();
        host.enable_data(true);
        Self {
            files: Default::default(),
            home,
            host_fingerprint: "",
            auth_failures: Default::default(),
            idle_time,
            idle_at: None,
            applying_policy: false,
            refreshing_components: false,
            saving_policy: false,
            draining_update: false,
            commands_stop_at: None,
            reload_idle: false,
            monitor: false,
            work: HashMap::new(),
            runner: None,
            closing: None,
            pipe: Outbox::default(),
            host,
            delegation: None,
        }
    }

    fn ready(&self) -> bool {
        self.runner
            .as_ref()
            .is_some_and(|runner| runner.phase == Phase::Ready)
    }

    fn done(&mut self, id: u32) {
        self.work.remove(&id);
        if self.work.is_empty() && self.ready() {
            self.idle_at = Some(Instant::now() + self.idle_time);
        }
    }

    fn host_priority(&self, frame: Frame) -> Result<()> {
        ensure!(self.host.priority(frame), "host control queue is full");
        Ok(())
    }

    fn pipe_priority(&self, frame: Frame) -> Result<()> {
        ensure!(self.pipe.priority(frame), "runner control queue is full");
        Ok(())
    }

    fn host_frame(&mut self, frame: Frame) -> Result<()> {
        let id = frame.envelope.stream;
        let frame = if frame.envelope.kind == "turn_cancel" {
            Frame::try_new(frame.envelope.stream, "cancel", frame.payload()?)?
        } else {
            frame
        };
        let kind = frame.envelope.kind.as_str();
        if kind == kotoyose_protocol::worktree_kinds::CREATE_CANCEL {
            if let Some(task_id) = frame.payload()?["task_id"].as_str() {
                crate::native_runner::worktrees::cancel(task_id);
            }
        } else if let Some(operation) = Operation::start(kind) {
            if self.work.contains_key(&id) {
                return Ok(());
            }
            let upload = (operation == Operation::FilePut)
                .then(|| frame.payload_as::<TransferId>().ok())
                .flatten()
                .map(|transfer| transfer.id);
            let refusal = if self.draining_update {
                Some("child app update is waiting for work to finish".to_owned())
            } else if self.saving_policy || self.applying_policy {
                Some("child policy is being applied".to_owned())
            } else if self.refreshing_components {
                Some("child providers are being refreshed".to_owned())
            } else if operation == Operation::Command && self.running_commands() >= COMMAND_LIMIT {
                Some(format!(
                    "This Child already runs {COMMAND_LIMIT} background commands"
                ))
            } else if operation == Operation::FileChunk && self.reading_chunks() >= MAX_DOWNLOADS {
                Some(format!(
                    "This Child already sends {MAX_DOWNLOADS} files at once"
                ))
            } else if let Some(busy) = self.busy(operation) {
                Some(busy)
            } else {
                let bytes = frame.body.len();
                (!self.pipe.push(frame)).then(|| {
                    format!(
                        "This Child has too much waiting to take {} MB more. Try again shortly.",
                        bytes.div_ceil(1_000_000)
                    )
                })
            };
            if let Some(message) = refusal {
                if operation == Operation::Turn && self.monitor {
                    local_log::record(self.home, LogEvent::TurnRefused(&message));
                }
                // 受け付けなかった chunk の受け取りは続けられない。
                if let Some(upload) = &upload {
                    self.files.abort(upload);
                }
                return self.host_priority(operation.error(id, &message, ""));
            }
            self.idle_at = None;
            let mut work = Work::new(operation);
            work.upload = upload;
            self.work.insert(id, work);
        } else if matches!(
            kind,
            "cancel"
                | "release"
                | "login_cancel"
                | "quota_cancel"
                | "status_cancel"
                | "session_collect_cancel"
                | "folder_list_cancel"
                | kotoyose_protocol::home_folder_kinds::LIST_CANCEL
                | "folder_create_cancel"
                | kotoyose_protocol::file_kinds::READ_CANCEL
                | kotoyose_protocol::file_transfer::CHUNK_CANCEL
                | kotoyose_protocol::file_transfer::PUT_CANCEL
                | kotoyose_protocol::file_transfer::REMOVE_CANCEL
                | kotoyose_protocol::file_adopt::EXPECT_CANCEL
                | kotoyose_protocol::file_adopt::ADOPT_CANCEL
                | "skill_have_cancel"
                | "skill_put_cancel"
                | kotoyose_protocol::model_list_kinds::LIST_CANCEL
                | kotoyose_protocol::child_log::READ_CANCEL
                | kotoyose_protocol::command::CANCEL
        ) {
            let release = kind == "release";
            if let Some(work) = self.work.get(&id) {
                if kind != work.operation.cancel()
                    && !(release && work.operation == Operation::Turn)
                {
                    return Ok(());
                }
                self.cancel(id, Some(frame))?;
            } else {
                self.host.discard(id);
                if release && self.ready() {
                    self.pipe_priority(frame)?;
                }
            }
        } else {
            let forwards = self.work.get(&id).is_some_and(|work| {
                work.cancel_by.is_none()
                    && !work.terminal
                    && ((kind == "permission_response" && work.operation == Operation::Turn)
                        || (kind == "login_input" && work.operation == Operation::Login))
            });
            if forwards && !self.pipe.push(frame) {
                self.overflow(id)?;
            }
        }
        Ok(())
    }

    /// これ以上受け付けられないときの理由。何が動いているかを添え、溜まった原因を追えるようにする。
    fn busy(&self, operation: Operation) -> Option<String> {
        let turn = operation == Operation::Turn;
        let mut running = std::collections::BTreeMap::<String, usize>::new();
        for work in self.work.values() {
            if (work.operation == Operation::Turn) == turn {
                *running.entry(format!("{:?}", work.operation)).or_default() += 1;
            }
        }
        let total: usize = running.values().sum();
        if turn {
            return (total >= TURN_LIMIT)
                .then(|| format!("This Child already runs {total} agents at once"));
        }
        (total >= REQUEST_LIMIT).then(|| {
            let kinds: Vec<_> = running
                .iter()
                .map(|(kind, count)| format!("{kind} {count}"))
                .collect();
            format!(
                "This Child is busy with {total} other requests ({})",
                kinds.join(", ")
            )
        })
    }

    /// 読んでいる途中の download の chunk の数。
    fn reading_chunks(&self) -> usize {
        self.work
            .values()
            .filter(|work| work.operation == Operation::FileChunk)
            .count()
    }

    /// 動いている (まだ止めていない) コマンドの数。
    fn running_commands(&self) -> usize {
        self.work
            .values()
            .filter(|work| work.operation == Operation::Command)
            .count()
    }

    /// 長いコマンドを待たせずに、設定の適用や更新を進める。適用・更新が待ち始めて `COMMAND_CHANGE_GRACE` たっても
    /// 終わらないコマンドは、`lost` と理由を Host へ返して止める (プロセスツリーごと)。
    fn stop_commands_blocking_changes(&mut self, now: Instant) -> Result<()> {
        let waiting = self.draining_update
            || self.saving_policy
            || self.applying_policy
            || self.refreshing_components;
        let blocking: Vec<u32> = self
            .work
            .iter()
            .filter(|(_, work)| {
                work.operation == Operation::Command && work.cancel_by.is_none() && !work.terminal
            })
            .map(|(id, _)| *id)
            .collect();
        if !waiting || blocking.is_empty() {
            self.commands_stop_at = None;
            return Ok(());
        }
        let at = *self
            .commands_stop_at
            .get_or_insert(now + COMMAND_CHANGE_GRACE);
        if now < at {
            return Ok(());
        }
        self.commands_stop_at = None;
        let reason = if self.draining_update {
            "The Child app is being updated"
        } else if self.refreshing_components {
            "The Child's providers are being refreshed"
        } else {
            "The Child's policy is being applied"
        };
        for id in blocking {
            self.cancel(id, None)?;
            self.host_priority(Frame::try_new(
                id,
                kotoyose_protocol::command::EXIT,
                json!({
                    "status": "lost",
                    "dropped_bytes": 0,
                    "reason": format!("{reason}; the command was stopped because it kept running for {} seconds after that began", COMMAND_CHANGE_GRACE.as_secs()),
                }),
            )?)?;
        }
        Ok(())
    }

    fn ready_to_install(&self, writing: bool) -> bool {
        !self.saving_policy && self.work.is_empty() && self.host.is_empty() && !writing
    }

    fn observe_changes(&mut self, current: Changes, applied: Changes) {
        self.saving_policy = current.saving_policy;
        self.applying_policy = current.policy != applied.policy;
        self.refreshing_components = current.components != applied.components;
    }

    fn cancel(&mut self, id: u32, frame: Option<Frame>) -> Result<()> {
        self.host.discard(id);
        let pending = self.pipe.discard(id);
        let work = self.work.get_mut(&id).expect("active stream");
        if let Some(upload) = work.upload.take() {
            self.files.abort(&upload);
        }
        let release = frame.as_ref().is_some_and(|f| f.envelope.kind == "release");
        if pending {
            self.done(id);
            if release && self.ready() {
                self.pipe_priority(frame.expect("release frame"))?;
            }
        } else if work.cancel_by.is_none() {
            work.cancel_by = Some(Instant::now() + CANCEL_TIMEOUT);
            let cancel =
                frame.unwrap_or_else(|| Frame::new(id, work.operation.cancel(), json!({})));
            self.pipe_priority(cancel)?;
        } else if release {
            self.pipe_priority(frame.expect("release frame"))?;
        }
        Ok(())
    }

    fn overflow(&mut self, id: u32) -> Result<()> {
        let work = &self.work[&id];
        let error = work
            .operation
            .error(id, "child stream queue overflow", &work.partial);
        self.cancel(id, None)?;
        self.host_priority(error)
    }

    fn runner_frame(&mut self, frame: Frame) -> Result<()> {
        let id = frame.envelope.stream;
        let kind = frame.envelope.kind.as_str();
        if id == 0 {
            let runner = self.runner.as_mut().expect("runner event has a runner");
            match kind {
                "runner_ready" => runner.ready(&frame, &self.pipe),
                "runner_stream_done" => {
                    ensure!(
                        runner.phase == Phase::Ready,
                        "unexpected runner_stream_done"
                    );
                    let id = frame
                        .payload()?
                        .get("stream")
                        .and_then(|v| v.as_u64())
                        .filter(|id| (1..=u64::from(MAX_STREAM)).contains(id))
                        .context("invalid runner_stream_done stream")?
                        as u32;
                    let work = self
                        .work
                        .get(&id)
                        .context("runner completed an unknown stream")?;
                    ensure!(
                        work.terminal || work.cancel_by.is_some(),
                        "runner omitted the stream terminal"
                    );
                    self.done(id);
                    Ok(())
                }
                "runner_stopped" => runner.stopped(&frame),
                _ => bail!("unexpected runner control"),
            }?;
            if kind == "runner_ready" && self.work.is_empty() {
                self.idle_at = Some(Instant::now() + self.idle_time);
            }
            return Ok(());
        }

        ensure!(self.ready(), "unexpected runner work frame");
        ensure!(
            !self.pipe.start_pending(id),
            "runner replied before dispatch"
        );
        self.forward(frame)
    }

    /// runner の出力を Host への送信待ちへ入れる (stream の状態の検査のあと)。
    fn forward(&mut self, frame: Frame) -> Result<()> {
        let id = frame.envelope.stream;
        let kind = frame.envelope.kind.as_str();
        let work = self
            .work
            .get_mut(&id)
            .context("runner replied to unknown stream")?;
        let Some(terminal) = work.operation.output(kind) else {
            // 表 (`Operation::output`) への足し忘れで、動いているほかの作業まで止めない。
            // 終わりを表す frame だったなら、`runner_stream_done` の検査が止める。
            tracing::warn!("dropped a runner frame of unknown kind {kind}");
            return Ok(());
        };
        if work.cancel_by.is_some() {
            return Ok(());
        }
        ensure!(!work.terminal, "runner output after stream terminal");
        if kind == "delta" {
            work.remember_delta(&frame);
        }
        // コマンドの出力は、送信待ちに入らなければ捨てて数える (止めない。ほかの stream を巻き込まない)。
        if kind == kotoyose_protocol::command::OUTPUT {
            let size = frame
                .payload()
                .ok()
                .and_then(|payload| {
                    payload["data"]
                        .as_str()
                        .map(|data| data.len() as u64 / 4 * 3)
                })
                .unwrap_or(0);
            if !self.host.push_capped(frame, COMMAND_OUTPUT_QUEUE_BYTES) {
                work.lost_output = work.lost_output.saturating_add(size);
            }
            return Ok(());
        }
        let frame = if kind == kotoyose_protocol::command::EXIT && work.lost_output > 0 {
            let mut payload = frame.payload()?;
            let dropped = payload["dropped_bytes"]
                .as_u64()
                .unwrap_or(0)
                .saturating_add(work.lost_output);
            payload["dropped_bytes"] = json!(dropped);
            Frame::try_new(id, kotoyose_protocol::command::EXIT, payload)?
        } else {
            frame
        };
        if self.host.push(frame) {
            work.terminal = terminal;
        } else {
            self.overflow(id)?;
        }
        Ok(())
    }

    fn close_runner(&mut self, reason: &'static str) {
        self.pipe.enable_data(false);
        self.pipe.clear_priority();
        self.idle_at = None;
        if let Some(runner) = self.runner.take() {
            self.closing = Some(runner.close(reason));
        }
    }

    fn failed(&mut self, error: &anyhow::Error) -> Result<()> {
        let reason = local_log::diagnostic(error);
        tracing::warn!("runner failure: {reason}");
        if self.monitor {
            local_log::record(self.home, LogEvent::RunnerFailure(&reason));
        }
        let message = format!("child runner failed: {reason}");
        let stopping = self
            .runner
            .as_ref()
            .is_some_and(|runner| matches!(runner.phase, Phase::Stopping | Phase::Stopped));
        self.close_runner("failure");
        if !stopping {
            for (id, work) in std::mem::take(&mut self.work) {
                self.pipe.discard(id);
                if let Some(upload) = &work.upload {
                    self.files.abort(upload);
                }
                if !work.terminal && work.cancel_by.is_none() {
                    // Previously queued output from this stream stays ahead of its terminal.
                    let error = work.operation.error(id, &message, &work.partial);
                    if !self.host.push(error) {
                        self.host.discard(id);
                        self.host_priority(work.operation.error(id, &message, &work.partial))?;
                    }
                }
            }
        }
        Ok(())
    }

    fn runner_event(&mut self, event: Result<Event>) -> Result<()> {
        let result = match event {
            Ok(Event::Read(Ok(Some(frame)))) => self.runner_frame(frame),
            Ok(Event::Read(Ok(None)))
                if self
                    .runner
                    .as_ref()
                    .is_some_and(|r| r.phase == Phase::Stopped) =>
            {
                self.close_runner("link_closed");
                Ok(())
            }
            Ok(Event::Read(Ok(None))) => Err(anyhow::anyhow!("unexpected runner EOF")),
            Ok(Event::Read(Err(_))) => Err(anyhow::anyhow!("invalid or truncated runner record")),
            // 頼んだ停止の後は、出力が閉じて終わる。
            Err(_)
                if self
                    .runner
                    .as_ref()
                    .is_some_and(|r| r.phase == Phase::Stopped) =>
            {
                self.close_runner("link_closed");
                Ok(())
            }
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            self.failed(&error)?;
        }
        Ok(())
    }

    fn deadline(&self) -> Option<Instant> {
        self.idle_at
            .into_iter()
            .chain(self.runner.as_ref().and_then(|r| r.deadline))
            .chain(self.work.values().filter_map(|work| work.cancel_by))
            .chain(self.commands_stop_at)
            .min()
    }

    fn update(&mut self, now: Instant) -> Result<()> {
        self.stop_commands_blocking_changes(now)?;
        if self
            .work
            .values()
            .any(|work| work.cancel_by.is_some_and(|at| now >= at))
        {
            self.failed(&anyhow::anyhow!("runner cancellation timed out"))?;
        }
        if let Some(runner) = &self.runner
            && runner.deadline.is_some_and(|at| now >= at)
        {
            self.failed(&anyhow::anyhow!("runner lifecycle timed out"))?;
        }
        if self.work.is_empty()
            && (self.applying_policy || self.refreshing_components || self.reload_idle)
            && self.ready()
        {
            self.idle_at = Some(now);
        }
        if self.idle_at.is_some_and(|at| now >= at) {
            self.idle_at = None;
            if let Some(runner) = &mut self.runner {
                let reason = if self.applying_policy {
                    "policy_changed"
                } else if self.refreshing_components {
                    "components_changed"
                } else if self.reload_idle {
                    "settings_changed"
                } else {
                    "idle"
                };
                self.reload_idle = false;
                if let Err(error) = runner.shutdown(&self.pipe, now, reason) {
                    self.failed(&error)?;
                }
            }
        }
        if self.runner.is_none() {
            self.reload_idle = false;
        }
        if self.runner.is_none() && self.closing.is_none() && !self.work.is_empty() {
            match Runner::start(
                self.home,
                self.delegation.clone(),
                &self.pipe,
                self.monitor,
                self.host_fingerprint,
                self.auth_failures.clone(),
                self.files.clone(),
            ) {
                Ok(runner) => self.runner = Some(runner),
                Err(error) => self.failed(&error)?,
            }
        }
        Ok(())
    }
}

/// 落とすと、受け取り中の添付ファイルをやめる。
struct CloseTransfers(std::sync::Arc<FileStore>);

impl Drop for CloseTransfers {
    fn drop(&mut self) {
        self.0.close_session();
    }
}

pub struct SessionEnd {
    pub uptime: Duration,
    pub result: Result<()>,
    pub reconnect: bool,
    pub installer: Option<update::Package>,
}

pub(crate) struct Params<'a> {
    pub home: &'a Path,
    pub idle: Duration,
    pub interval: Duration,
    /// Host が更新の状態を受け取れるか。
    pub update_status: bool,
    pub control: Option<&'a Control>,
    pub applied: Changes,
    pub delegation: Option<crate::delegation_relay::Connection>,
}

pub(crate) async fn run(
    link: (Socket, String),
    stop: &mut watch::Receiver<bool>,
    params: Params<'_>,
) -> SessionEnd {
    let Params {
        home,
        idle,
        interval,
        update_status,
        control,
        applied,
        mut delegation,
    } = params;
    let (ws, fingerprint) = link;
    let started = Instant::now();
    let mut mux = Mux::new(home, idle);
    mux.host_fingerprint = &fingerprint;
    if let Some(control) = control {
        mux.auth_failures = control.auth_failures.clone();
        mux.files = control.files.clone();
    }
    // 接続が終わったら (この future が途中で捨てられても) 受け取り中の添付ファイルをやめる。再開はしない。
    let _transfers = CloseTransfers(mux.files.clone());
    mux.delegation = delegation.as_ref().map(|relay| relay.link.clone());
    mux.monitor = control.is_some();
    let mut changes = control.map(Control::changes);
    let mut seen = applied;
    let (mut sink, mut source) = ws.split();
    let outbox = mux.host.clone();
    let (writer_stopped, mut failure) = oneshot::channel();
    let writing = Rc::new((Cell::new(false), Notify::new()));
    let writer_state = writing.clone();
    let writer = tokio::task::spawn_local(async move {
        let result = loop {
            let frame = outbox.next().await;
            writer_state.0.set(true);
            let result = timeout(
                write_timeout(frame.body.len()),
                sink.send(Message::Text(frame.body.into())),
            )
            .await;
            writer_state.0.set(false);
            writer_state.1.notify_one();
            match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => break link::ws_error(error),
                Err(_) => break anyhow::anyhow!("host socket write timed out"),
            }
        };
        let _ = writer_stopped.send(result);
    });
    let mut reconnect = false;
    let mut installer = None;
    let mut transfer = update::Transfer::default();
    let update = control.map(|control| &control.update);
    let mut reporter = update::Reporter::default();
    let mut update_allowed = update::host_update_allowed(home);
    let result = async {
        let mut send_at = Instant::now();
        let mut receive_by = send_at + interval * 3;
        let heartbeat = interval.min(Duration::from_secs(20));
        loop {
            let now = Instant::now();
            let next = control::current(&mut changes);
            mux.observe_changes(next, applied);
            // 設定を保存したら、許可を読み直す。切られていれば、Host が頼んだ更新はここで捨てる。
            if next.policy != seen.policy {
                update_allowed = update::host_update_allowed(home);
                if let Some(update) = update
                    && !update_allowed
                    && update.remote_pending()
                {
                    update.revoke_remote();
                    transfer.abort();
                }
            }
            if let Some((_, idle)) = next.idle
                && next.idle != seen.idle
            {
                mux.idle_time = idle;
                mux.reload_idle |= mux.runner.as_ref().is_some_and(|runner| {
                    matches!(runner.phase, Phase::Ready | Phase::Starting)
                });
            }
            seen = next;
            if let Some(update) = update {
                transfer.expire(update, now);
                if let Some(request) = transfer.request(update, home, now) {
                    mux.host_priority(request)?;
                }
                if update.install(home, mux.ready_to_install(writing.0.get())) {
                    installer = transfer.take_verified();
                    if update_status {
                        reporter.report(&update.view(), update_allowed, |frame| {
                            mux.host.priority(frame)
                        });
                        // 入れ替えで回線を閉じる前に、「入れ替え中」を送り切る。
                        let _ = timeout(CANCEL_TIMEOUT, async {
                            while !mux.host.is_empty() || writing.0.get() {
                                writing.1.notified().await;
                            }
                        })
                        .await;
                    }
                    return Ok(());
                }
                mux.draining_update = update.draining();
                if update_status {
                    reporter.report(&update.view(), update_allowed, |frame| {
                        mux.host.priority(frame)
                    });
                }
            }
            if !mux.draining_update && (mux.applying_policy || mux.refreshing_components) && !mux.saving_policy && mux.work.is_empty() && mux.runner.is_none()
                && mux.closing.is_none() && mux.host.is_empty() && !writing.0.get()
            {
                reconnect = true;
                return Ok(());
            }
            ensure!(now < receive_by, "host heartbeat timed out");
            if now >= send_at {
                mux.host_priority(Frame::new(0, "heartbeat", json!({})))?;
                send_at = now + heartbeat;
            }
            mux.update(now)?;
            if let Some(control) = control {
                control.runner(
                    mux.runner.is_some() || mux.closing.is_some(),
                    mux.work.len(),
                    mux.runner.as_ref().and_then(|runner| runner.memory.clone()),
                    mux.saving_policy || mux.applying_policy,
                );
            }
            let tick = send_at
                .min(receive_by)
                .min(mux.deadline().unwrap_or(send_at))
                .min(transfer.deadline().unwrap_or(send_at));
            tokio::select! {
                _ = stop.wait_for(|stop| *stop) => return Ok(()),
                _ = control::changed(&mut changes) => {},
                _ = writing.1.notified(), if mux.applying_policy || mux.refreshing_components || mux.draining_update => {},
                _ = async { update.expect("update control").changed().await }, if update.is_some() => {},
                error = &mut failure => return Err(error.context("host writer stopped")?),
                _ = sleep_until(tick) => {},
                Some(command) = async { delegation.as_mut().expect("active relay").next().await }, if delegation.is_some() => {
                    delegation.as_mut().expect("active relay").forward(command, &mux.host);
                },
                event = runner::next(mux.runner.as_mut()) => mux.runner_event(event)?,
                // 旧 Runner の子孫を回収する間も heartbeat と host の入力を処理する。
                result = async { mux.closing.as_mut().expect("runner cleanup task").await }, if mux.closing.is_some() => {
                    mux.closing = None;
                    result.context("runner cleanup task failed")?;
                },
                message = source.next() => match message {
                    None | Some(Ok(Message::Close(_))) => bail!("disconnected from host"),
                    Some(Err(error)) => return Err(link::ws_error(error)),
                    Some(Ok(Message::Text(body))) => {
                        let frame = link::parse_host_text(&body)?;
                        if frame.envelope.stream != 0 {
                            if let Some(changes) = &changes {
                                mux.observe_changes(*changes.borrow(), applied);
                            }
                            mux.host_frame(frame)?;
                        } else if frame.envelope.kind == kotoyose_protocol::delegation_relay::RESULT {
                            if let Some(relay) = &mut delegation
                                && relay.reply(&frame).is_err()
                            {
                                tracing::warn!("invalid delegation relay response");
                            }
                        } else if frame.envelope.kind == "heartbeat" {
                            receive_by = Instant::now() + interval * 3;
                        } else if frame.envelope.kind == "host_mcp_catalog" {
                            if frame.payload().and_then(|payload| {
                                crate::host_mcp::store_catalog(home, &fingerprint, &payload)
                            }).is_err() {
                                tracing::warn!("host MCP catalog could not be stored");
                            }
                        } else if matches!(frame.envelope.kind.as_str(), "provider_catalog" | "provider_declarations") {
                            match frame.payload() {
                                Ok(payload) => {
                                    if let Err(error) =
                                        crate::declarations::store_catalog(mux.home, &payload)
                                    {
                                        tracing::warn!(
                                            "provider catalog was not stored: {}",
                                            crate::declarations::store_failure_text(&error.to_string())
                                        );
                                    }
                                }
                                Err(_) => {
                                    crate::declarations::note_store_failure(
                                        mux.home,
                                        "invalid provider catalog",
                                    );
                                    tracing::warn!(
                                        "provider catalog was not stored: invalid provider catalog"
                                    );
                                }
                            }
                        } else if frame.envelope.kind == update_remote::INSTALL {
                            if let Some(update) = update {
                                update_allowed = update::host_update_allowed(home);
                                let payload = frame.payload_as::<update_remote::Install>();
                                let outcome = payload
                                    .map_err(|_| update::Refusal::Invalid)
                                    .and_then(|install| update.request_remote(home, &install.sha256));
                                match outcome {
                                    // 受けたことを、取得を始める前に知らせる。
                                    Ok(()) => reporter.report(&update.view(), update_allowed, |frame| {
                                        mux.host.priority(frame)
                                    }),
                                    Err(reason) => mux.host_priority(Frame::new(
                                        0,
                                        update_remote::REFUSED,
                                        json!(update_remote::Refused { reason }),
                                    ))?,
                                }
                            }
                        } else if frame.envelope.kind.starts_with("app_update_") {
                            if let Some(update) = update {
                                transfer.frame(update, frame).await;
                            }
                        } else if frame.envelope.kind == "reject" {
                            return Err(link::reject(&frame));
                        }
                    }
                    Some(Ok(_)) => {}
                }
            }
        }
    }
    .await;
    drop(transfer);
    if let Some(update) = update {
        update.disconnected();
    }
    let uptime = started.elapsed();
    writer.abort();
    drop(source);
    mux.close_runner("link_closed");
    if let Some(closing) = mux.closing
        && let Err(error) = closing.await
    {
        tracing::warn!("runner cleanup task failed: {error}");
    }
    if let Some(control) = control {
        control.runner(false, 0, None, false);
    }
    SessionEnd {
        uptime,
        result,
        reconnect,
        installer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pending_update_keeps_queued_turns_and_refuses_new_work() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        mux.host_frame(Frame::new(1, "turn", json!({}))).unwrap();
        mux.draining_update = true;
        mux.host_frame(Frame::new(2, "turn", json!({}))).unwrap();
        assert!(mux.work.contains_key(&1));
        assert!(!mux.work.contains_key(&2));
        assert!(!mux.ready_to_install(false));
        mux.cancel(1, None).unwrap();
        assert!(
            !mux.ready_to_install(false),
            "wait for the host writer as well"
        );
        assert_eq!(mux.host.next().await.envelope.stream, 2);
        assert!(mux.ready_to_install(false));
    }

    #[tokio::test]
    async fn folder_cancel_frees_pending_work_slot_and_reaches_runner_after_dispatch() {
        for kind in ["folder_list", "home_folder_list"] {
            let mut mux = Mux::new(Path::new("."), Duration::ZERO);
            mux.host_frame(Frame::new(1, kind, json!({}))).unwrap();
            assert!(mux.pipe.start_pending(1));
            mux.host_frame(Frame::new(1, &format!("{kind}_cancel"), json!({})))
                .unwrap();
            assert!(!mux.pipe.start_pending(1), "{kind}");
            assert!(mux.work.is_empty(), "{kind}");

            mux.pipe.enable_data(true);
            mux.host_frame(Frame::new(2, kind, json!({}))).unwrap();
            assert_eq!(mux.pipe.next().await.envelope.kind, kind);
            let cancel = format!("{kind}_cancel");
            mux.host_frame(Frame::new(2, &cancel, json!({}))).unwrap();
            assert!(mux.work[&2].cancel_by.is_some());
            assert_eq!(mux.pipe.next().await.envelope.kind, cancel);
        }
    }

    #[tokio::test]
    async fn a_turns_session_reaches_the_host_and_an_unknown_kind_stops_nothing() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        mux.pipe.enable_data(true);
        mux.host_frame(Frame::new(1, "turn", json!({}))).unwrap();
        assert_eq!(mux.pipe.next().await.envelope.kind, "turn");
        for kind in [kotoyose_protocol::TURN_SESSION, "from_the_future", "result"] {
            mux.forward(Frame::new(1, kind, json!({}))).unwrap();
        }
        assert_eq!(
            mux.host.next().await.envelope.kind,
            kotoyose_protocol::TURN_SESSION
        );
        assert_eq!(mux.host.next().await.envelope.kind, "result");
        assert!(mux.work[&1].terminal);
    }

    #[tokio::test]
    async fn an_idle_stop_is_not_recorded_as_a_failure() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let home = tempfile::tempdir().unwrap();
                let mut mux = Mux::new(home.path(), Duration::ZERO);
                mux.runner = Some(
                    Runner::start(
                        home.path(),
                        None,
                        &mux.pipe,
                        true,
                        "",
                        mux.auth_failures.clone(),
                        mux.files.clone(),
                    )
                    .unwrap(),
                );
                while mux.runner.is_some() {
                    let event = runner::next(mux.runner.as_mut()).await;
                    mux.runner_event(event).unwrap();
                    mux.update(Instant::now()).unwrap();
                }
                mux.closing.take().unwrap().await.unwrap();
                let log = local_log::tail(home.path()).unwrap().join("\n");
                assert!(log.contains("reason=idle"), "{log}");
                assert!(!log.contains("runner failed"), "{log}");
            })
            .await;
    }

    #[test]
    fn capacity_and_pre_dispatch_cancel() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        for stream in 1..=33 {
            mux.host_frame(Frame::new(stream, "turn", json!({})))
                .unwrap();
        }
        assert_eq!(mux.work.len(), TURN_LIMIT);
        assert!(!mux.work.contains_key(&33));
        mux.host_frame(Frame::new(4, "cancel", json!({}))).unwrap();
        assert!(!mux.work.contains_key(&4));
        mux.host_frame(Frame::new(34, "quota", json!({}))).unwrap();
        assert!(mux.work.contains_key(&34));
        assert!(mux.runner.is_none());
    }

    #[tokio::test]
    async fn policy_apply_preserves_existing_work_and_rejects_new_streams() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        mux.host_frame(Frame::new(1, "turn", json!({}))).unwrap();
        mux.applying_policy = true;
        for (id, start, expected) in [
            (2, "turn", "error"),
            (3, "login", "login_error"),
            (4, "quota", "quota_error"),
            (5, "status", "status_error"),
        ] {
            mux.host_frame(Frame::new(id, start, json!({}))).unwrap();
            let error = mux.host.next().await;
            assert_eq!(
                (error.envelope.stream, error.envelope.kind.as_str()),
                (id, expected)
            );
        }
        assert_eq!(mux.work.len(), 1);
        assert!(mux.pipe.start_pending(1));
    }

    #[tokio::test]
    async fn a_failed_policy_write_resumes_accepting_work_without_reconnecting() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        let control = std::sync::Arc::new(Control::new(|| {}));
        let changes = control.changes();
        let applied = *changes.borrow();
        let write = control.begin_policy_save();
        mux.observe_changes(*changes.borrow(), applied);
        mux.host_frame(Frame::new(1, "turn", json!({}))).unwrap();
        assert_eq!(mux.host.next().await.envelope.kind, "error");
        assert!(mux.work.is_empty());
        assert!(!mux.applying_policy);

        drop(write);
        mux.observe_changes(*changes.borrow(), applied);
        mux.host_frame(Frame::new(2, "turn", json!({}))).unwrap();
        assert!(mux.pipe.start_pending(2));
        assert!(!mux.applying_policy);
    }

    #[tokio::test]
    async fn cleanup_keeps_the_mux_available_and_defers_starting_a_replacement() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        let (finish, cleaning) = oneshot::channel();
        let closing = tokio::spawn(async {
            let _ = cleaning.await;
        });
        mux.closing = Some(closing);

        let now = Instant::now();
        mux.host_frame(Frame::new(1, "turn", json!({}))).unwrap();
        mux.update(now).unwrap();
        assert!(mux.runner.is_none());
        mux.host_priority(Frame::new(0, "heartbeat", json!({})))
            .unwrap();
        assert_eq!(mux.host.next().await.envelope.kind, "heartbeat");
        assert!(mux.pipe.start_pending(1));

        mux.host_frame(Frame::new(1, "cancel", json!({}))).unwrap();
        assert!(mux.work.is_empty());
        finish.send(()).unwrap();
        mux.closing.take().unwrap().await.unwrap();
    }

    #[tokio::test]
    async fn a_refused_or_cancelled_direct_file_request_is_answered_in_its_own_kind() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        for (id, kind) in [(1, "file_expect"), (2, "file_adopt")] {
            mux.host_frame(Frame::new(id, kind, json!({}))).unwrap();
            assert!(mux.work.contains_key(&id));
            mux.host_frame(Frame::new(id, &format!("{kind}_cancel"), json!({})))
                .unwrap();
            assert!(!mux.work.contains_key(&id), "{kind}");
        }
        mux.applying_policy = true;
        for (id, kind) in [(3, "file_expect"), (4, "file_adopt")] {
            mux.host_frame(Frame::new(id, kind, json!({}))).unwrap();
            let error = mux.host.next().await;
            assert_eq!(error.envelope.kind, format!("{kind}_error"));
            assert_eq!(error.payload().unwrap()["reason"], "unavailable");
        }
    }

    #[tokio::test]
    async fn downloads_are_capped_and_a_finished_or_cancelled_one_frees_its_place() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        for stream in 1..=3 {
            mux.host_frame(Frame::new(stream, "file_chunk", json!({})))
                .unwrap();
        }
        assert!(mux.work.contains_key(&1) && mux.work.contains_key(&2));
        assert!(!mux.work.contains_key(&3));
        let refused = mux.host.next().await;
        assert_eq!(
            (refused.envelope.stream, refused.envelope.kind.as_str()),
            (3, "file_chunk_error")
        );
        assert_eq!(refused.payload().unwrap()["reason"], "busy");

        // 送る前に取り消した 1 件ぶんは、次の要求に空く。
        mux.host_frame(Frame::new(1, "file_chunk_cancel", json!({})))
            .unwrap();
        mux.host_frame(Frame::new(4, "file_chunk", json!({})))
            .unwrap();
        assert!(mux.work.contains_key(&4));
    }

    #[tokio::test]
    async fn overflow_discards_only_the_affected_lane_and_prioritizes_cancel() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        mux.pipe.enable_data(true);
        mux.host_frame(Frame::new(1, "login", json!({}))).unwrap();
        assert_eq!(mux.pipe.next().await.envelope.kind, "login");
        mux.host_frame(Frame::new(2, "quota", json!({}))).unwrap();
        assert!(mux.host.push(Frame::new(1, "login_output", json!({}))));
        assert!(mux.host.push(Frame::new(2, "quota_result", json!({}))));

        mux.overflow(1).unwrap();
        assert!(mux.work[&1].cancel_by.is_some());
        assert!(mux.work[&2].cancel_by.is_none());
        assert_eq!(mux.pipe.next().await.envelope.kind, "login_cancel");
        assert_eq!(mux.pipe.next().await.envelope.kind, "quota");
        let error = mux.host.next().await;
        assert_eq!(
            (error.envelope.stream, error.envelope.kind.as_str()),
            (1, "login_error")
        );
        assert_eq!(mux.host.next().await.envelope.kind, "quota_result");
    }

    /// 1 つ目の chunk を受け取った状態の Mux を作る。
    fn receiving(root: &Path) -> (Mux<'static>, serde_json::Value) {
        use crate::native_runner::file_receive::{FileStore, Limits};
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        mux.files = std::sync::Arc::new(FileStore::new(Some(root.to_owned()), Limits::default()));
        let next = json!({
            "id":"11111111-1111-4111-8111-111111111111", "name":"a.bin", "size":6,
            "sha256":"0".repeat(64), "offset":3, "data":"ZGVm", "last":true,
        });
        let mut first = next.clone();
        first["offset"] = json!(0);
        first["last"] = json!(false);
        mux.files
            .put(&serde_json::from_value(first).unwrap(), &Default::default())
            .unwrap();
        assert!(part(root).exists());
        (mux, next)
    }

    fn part(root: &Path) -> std::path::PathBuf {
        root.join("11111111-1111-4111-8111-111111111111.part")
    }

    #[tokio::test]
    async fn a_file_chunk_that_is_cancelled_refused_or_lost_ends_its_transfer() {
        let temp = tempfile::tempdir().unwrap();
        for case in [
            "queued",
            "dispatched",
            "refused",
            "runner failure",
            "session end",
        ] {
            let root = temp.path().join(case);
            let (mut mux, next) = receiving(&root);
            let put = Frame::new(1, "file_put", next);
            let cancel = Frame::new(1, "file_put_cancel", json!({}));
            match case {
                "queued" => {
                    mux.host_frame(put).unwrap();
                    mux.host_frame(cancel).unwrap();
                    assert!(mux.work.is_empty());
                }
                "dispatched" => {
                    mux.pipe.enable_data(true);
                    mux.host_frame(put).unwrap();
                    assert_eq!(mux.pipe.next().await.envelope.kind, "file_put");
                    mux.host_frame(cancel).unwrap();
                    assert_eq!(mux.pipe.next().await.envelope.kind, "file_put_cancel");
                }
                "refused" => {
                    mux.draining_update = true;
                    mux.host_frame(put).unwrap();
                    let error = mux.host.next().await;
                    assert_eq!(error.envelope.kind, "file_put_error");
                    assert_eq!(error.payload().unwrap()["reason"], "unavailable");
                }
                "runner failure" => {
                    mux.host_frame(put).unwrap();
                    mux.failed(&anyhow::anyhow!("boom")).unwrap();
                }
                _ => drop(CloseTransfers(mux.files.clone())),
            }
            assert!(!part(&root).exists(), "{case}");
        }
    }

    fn command_start(id: u32) -> Frame {
        Frame::new(id, kotoyose_protocol::command::START, json!({}))
    }

    #[tokio::test]
    async fn a_command_cancel_reaches_the_runner_and_frees_a_command_not_yet_dispatched() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        mux.pipe.enable_data(true);
        mux.host_frame(command_start(1)).unwrap();
        assert_eq!(
            mux.pipe.next().await.envelope.kind,
            kotoyose_protocol::command::START
        );
        // 動いている最中の取消は runner へ渡り、そのあとの出力は捨てる (取消を送った印が付く)。
        let cancel = Frame::new(1, kotoyose_protocol::command::CANCEL, json!({}));
        mux.host_frame(cancel).unwrap();
        assert!(mux.work[&1].cancel_by.is_some());
        let sent = mux.pipe.next().await;
        assert_eq!(
            (sent.envelope.stream, sent.envelope.kind.as_str()),
            (1, kotoyose_protocol::command::CANCEL)
        );
        // 別の種類の取消 (turn の cancel) では止まらない。
        mux.host_frame(command_start(2)).unwrap();
        mux.host_frame(Frame::new(2, "cancel", json!({}))).unwrap();
        assert!(mux.work[&2].cancel_by.is_none());
    }

    #[tokio::test]
    async fn commands_are_capped_so_they_cannot_fill_the_work_shared_with_turns() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        for id in 1..=COMMAND_LIMIT as u32 {
            mux.host_frame(command_start(id)).unwrap();
        }
        assert_eq!(mux.running_commands(), COMMAND_LIMIT);
        mux.host_frame(command_start(100)).unwrap();
        let refused = mux.host.next().await;
        assert_eq!(
            (refused.envelope.stream, refused.envelope.kind.as_str()),
            (100, kotoyose_protocol::command::ERROR)
        );
        assert!(
            refused.payload().unwrap()["message"]
                .as_str()
                .unwrap()
                .contains("already runs")
        );
        assert!(!mux.work.contains_key(&100));
        // turn は、コマンドが上限まで動いていても残りの枠を使える。
        for id in 200..200 + TURN_LIMIT as u32 {
            mux.host_frame(Frame::new(id, "turn", json!({}))).unwrap();
        }
        assert_eq!(mux.work.len(), COMMAND_LIMIT + TURN_LIMIT);
    }

    /// 状態の確認やフォルダの一覧が溜まっても、turn は始められる。断るときは、何が溜まっているかを言う。
    #[tokio::test]
    async fn piled_up_requests_do_not_keep_a_turn_out() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        for id in 1..=20 {
            mux.host_frame(Frame::new(id, "status", json!({}))).unwrap();
        }
        for id in 21..=REQUEST_LIMIT as u32 {
            mux.host_frame(Frame::new(id, "folder_list", json!({})))
                .unwrap();
        }
        mux.host_frame(Frame::new(100, "status", json!({})))
            .unwrap();
        let refused = mux.host.next().await.payload().unwrap()["message"].to_string();
        assert!(refused.contains("FolderList 12, Status 20"), "{refused}");
        mux.host_frame(Frame::new(101, "turn", json!({}))).unwrap();
        assert!(mux.work.contains_key(&101));
    }

    #[test]
    fn a_turn_larger_than_the_shared_queue_is_accepted() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        let image = "x".repeat(20 * 1024 * 1024);
        mux.host_frame(Frame::new(1, "turn", json!({"prompt": image})))
            .unwrap();
        assert!(mux.work.contains_key(&1));
    }

    /// 長いコマンドが、policy の適用・provider の更新・app の更新を止め続けない。
    #[tokio::test]
    async fn a_long_command_is_stopped_as_lost_when_a_change_has_waited_for_it_too_long() {
        for change in ["policy", "components", "update", "saving"] {
            let mut mux = Mux::new(Path::new("."), Duration::ZERO);
            mux.pipe.enable_data(true);
            mux.host_frame(command_start(1)).unwrap();
            assert_eq!(
                mux.pipe.next().await.envelope.kind,
                kotoyose_protocol::command::START
            );
            let now = Instant::now();
            // 変更が無いあいだは、いつまでも止めない。
            mux.stop_commands_blocking_changes(now + Duration::from_secs(3600))
                .unwrap();
            assert!(mux.work[&1].cancel_by.is_none(), "{change}");
            match change {
                "policy" => mux.applying_policy = true,
                "components" => mux.refreshing_components = true,
                "update" => mux.draining_update = true,
                _ => mux.saving_policy = true,
            }
            // 待ち始めてしばらくは、そのまま待つ。起こす時刻も出す。
            mux.stop_commands_blocking_changes(now).unwrap();
            assert!(mux.work[&1].cancel_by.is_none(), "{change}");
            assert!(mux.deadline().is_some(), "{change}");
            mux.stop_commands_blocking_changes(now + COMMAND_CHANGE_GRACE - Duration::from_secs(1))
                .unwrap();
            assert!(mux.work[&1].cancel_by.is_none(), "{change}");
            // 猶予を過ぎたら、runner に取消を送り、Host へは理由つきの lost を返す。
            mux.stop_commands_blocking_changes(now + COMMAND_CHANGE_GRACE + Duration::from_secs(1))
                .unwrap();
            assert!(mux.work[&1].cancel_by.is_some(), "{change}");
            assert_eq!(
                mux.pipe.next().await.envelope.kind,
                kotoyose_protocol::command::CANCEL,
                "{change}"
            );
            let exit = mux.host.next().await;
            assert_eq!(exit.envelope.kind, kotoyose_protocol::command::EXIT);
            let payload = exit.payload().unwrap();
            assert_eq!(payload["status"], "lost", "{change}");
            assert!(
                payload["reason"]
                    .as_str()
                    .unwrap()
                    .contains("the command was stopped"),
                "{change}: {payload}"
            );
            // 2 度は止めない。
            mux.stop_commands_blocking_changes(now + Duration::from_secs(600))
                .unwrap();
            assert!(mux.host.is_empty(), "{change}");
        }
    }

    #[tokio::test]
    async fn turns_are_not_stopped_by_the_command_grace() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        mux.host_frame(Frame::new(1, "turn", json!({}))).unwrap();
        mux.applying_policy = true;
        let now = Instant::now();
        mux.stop_commands_blocking_changes(now + Duration::from_secs(3600))
            .unwrap();
        assert!(mux.work[&1].cancel_by.is_none());
        assert!(mux.commands_stop_at.is_none());
    }

    /// 騒がしいコマンドの出力が共有の送信待ちを埋めても、同じ Child の turn は巻き添えにならない。
    #[tokio::test]
    async fn a_noisy_command_cannot_fill_the_shared_queue_or_take_a_turn_down() {
        let mut mux = Mux::new(Path::new("."), Duration::ZERO);
        mux.host_frame(command_start(1)).unwrap();
        mux.host_frame(Frame::new(2, "turn", json!({}))).unwrap();
        let chunk = serde_json::to_value(kotoyose_protocol::command::Output::new(&vec![
            b'x';
            kotoyose_protocol::command::OUTPUT_CHUNK_BYTES
        ]))
        .unwrap();
        let sent = 100usize;
        for _ in 0..sent {
            mux.forward(Frame::new(
                1,
                kotoyose_protocol::command::OUTPUT,
                chunk.clone(),
            ))
            .unwrap();
        }
        // 出力は枠の分だけ入り、あとは捨てた。コマンドは止まらない (overflow にしない)。
        assert!(mux.work[&1].cancel_by.is_none());
        let lost = mux.work[&1].lost_output;
        assert!(lost > 0);
        let queued = (sent as u64 * 32 * 1024 - lost) as usize;
        assert!(queued <= COMMAND_OUTPUT_QUEUE_BYTES, "{queued}");
        // 共有の送信待ちには、turn の frame が必ず入る (8 MiB に近い量まで)。
        let delta = json!({"text":"y".repeat(100 * 1024)});
        for _ in 0..70 {
            mux.forward(Frame::new(2, "delta", delta.clone())).unwrap();
        }
        assert!(mux.work[&2].cancel_by.is_none());
        assert!(!mux.work[&2].terminal);
        // 終わりの frame には、捨てた分が `dropped_bytes` に足される。
        mux.forward(Frame::new(
            1,
            kotoyose_protocol::command::EXIT,
            json!({"status":"exited","exit_code":0,"dropped_bytes":5}),
        ))
        .unwrap();
        assert!(mux.work[&1].terminal);
        let mut exit = None;
        while let Some(frame) = {
            mux.host.enable_data(true);
            if mux.host.is_empty() {
                None
            } else {
                Some(mux.host.next().await)
            }
        } {
            if frame.envelope.kind == kotoyose_protocol::command::EXIT {
                exit = Some(frame.payload().unwrap());
            }
        }
        assert_eq!(exit.unwrap()["dropped_bytes"], 5 + lost);
    }

    /// 偽の Host (TLS WebSocket)。Child の session を本物の回線で動かし、Host 側の送受信口を渡す。
    async fn with_fake_host(
        home: &Path,
        update_status: bool,
        host: impl AsyncFnOnce(
            &mut tokio_tungstenite::WebSocketStream<
                tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
            >,
        ),
    ) {
        let identity = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![identity.cert.der().clone()],
            rustls::pki_types::PrivateKeyDer::try_from(identity.signing_key.serialize_der())
                .unwrap(),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let pin = link::fingerprint(identity.cert.der());
        let accept = async {
            let (tcp, _) = listener.accept().await.unwrap();
            let tls = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config))
                .accept(tcp)
                .await
                .unwrap();
            tokio_tungstenite::accept_async(tls).await.unwrap()
        };
        let (mut server, connected) = tokio::join!(accept, link::connect(&address, &pin, None));
        let (socket, _) = connected.unwrap();
        let control = Control::new(|| {});
        let (stop, mut stopping) = watch::channel(false);
        let session = run(
            (socket, pin),
            &mut stopping,
            Params {
                home,
                idle: Duration::from_secs(60),
                interval: Duration::from_secs(60),
                update_status,
                control: Some(&control),
                applied: Changes::default(),
                delegation: None,
            },
        );
        let script = async {
            host(&mut server).await;
            stop.send(true).unwrap();
        };
        let (ended, ()) = tokio::join!(session, script);
        ended.result.unwrap();
        assert!(ended.installer.is_none());
    }

    type FakeHost =
        tokio_tungstenite::WebSocketStream<tokio_rustls::server::TlsStream<tokio::net::TcpStream>>;

    async fn tell(host: &mut FakeHost, kind: &str, payload: serde_json::Value) {
        let body = Frame::new(0, kind, payload).body;
        host.send(Message::Text(body.into())).await.unwrap();
    }

    /// heartbeat を除く、次の frame。
    async fn heard(host: &mut FakeHost) -> (String, serde_json::Value) {
        loop {
            let message = timeout(Duration::from_secs(5), host.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let Message::Text(body) = message else {
                continue;
            };
            let frame = link::parse_host_text(&body).unwrap();
            if frame.envelope.kind != "heartbeat" {
                return (frame.envelope.kind.clone(), frame.payload().unwrap());
            }
        }
    }

    fn offer() -> serde_json::Value {
        json!({"version": crate::VERSION, "build_id": "a".repeat(40), "size": 3, "sha256": "b".repeat(64)})
    }

    async fn silent(host: &mut FakeHost) {
        assert!(
            timeout(Duration::from_millis(200), heard(host))
                .await
                .is_err()
        );
    }

    fn home_with_policy(permission: Option<bool>) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let mut policy: serde_json::Value =
            serde_json::from_str(crate::state::EMPTY_POLICY).unwrap();
        if let Some(permission) = permission {
            policy["host_app_update"] = permission.into();
        }
        std::fs::write(home.path().join("policy.json"), policy.to_string()).unwrap();
        home
    }

    #[tokio::test]
    async fn a_host_request_downloads_nothing_unless_the_owner_allowed_it() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let sha256 = "b".repeat(64);
                // 無指定と off は同じ。許可ありでも、入れ替えられない入れ方なら断る。
                for (permission, reason) in [
                    (None, "not_allowed"),
                    (Some(false), "not_allowed"),
                    (Some(true), "unsupported"),
                ] {
                    let home = home_with_policy(permission);
                    with_fake_host(home.path(), true, async |host| {
                        let (kind, status) = heard(host).await;
                        assert_eq!(kind, "app_update_status");
                        assert_eq!(status["allowed"], permission == Some(true));
                        assert_eq!(status["phase"], "idle");
                        tell(host, "app_update_offer", offer()).await;
                        tell(host, "app_update_install", json!({"sha256": sha256})).await;
                        assert_eq!(
                            heard(host).await,
                            ("app_update_refused".into(), json!({"reason": reason}))
                        );
                        // URL や割り込みを足した要求は、形ごと受けない。
                        tell(
                            host,
                            "app_update_install",
                            json!({"sha256": sha256, "url": "https://example.invalid", "interrupt": true}),
                        )
                        .await;
                        assert_eq!(
                            heard(host).await,
                            ("app_update_refused".into(), json!({"reason": "invalid"}))
                        );
                        // `app_update_get` は来ない。
                        silent(host).await;
                    })
                    .await;
                    assert_eq!(home.path().read_dir().unwrap().count(), 1);
                }
            })
            .await;
    }

    #[tokio::test]
    async fn an_old_host_receives_no_update_status() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let home = home_with_policy(Some(true));
                with_fake_host(home.path(), false, async |host| {
                    tell(host, "app_update_offer", offer()).await;
                    silent(host).await;
                })
                .await;
            })
            .await;
    }
}
