//! Host の置き場から Child への送り出しと、Child に送ったものの片付け。
//!
//! 送る側の約束は `kotoyose_protocol::file_transfer` の説明のとおり。転送はファイルごとの task で、turn と
//! mTLS の読み手を止めない。進みと失敗の理由はメモリだけに持つ (再起動で `delivering` は `failed` になる)。
//!
//! 順序の約束: Child の path を台帳に入れて `ready` にしてから、Host の実体を消す。逆だと、間で落ちたときに
//! どこにも実体が無いまま `ready` になる行ができる。消し損ねた実体は掃除が拾う。

use super::FileInbox;
use crate::{
    child_hub::{ChildFeature, ChildHub},
    error::AppError,
    work_gauge::{WorkGauge, WorkGuard},
};
use axum::http::StatusCode;
use base64::Engine as _;
use chrono::Utc;
use kotoyose_protocol::file_transfer as wire;
use kotoyose_storage::{FileRecord, FileState, SessionRepository};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{io::AsyncReadExt, sync::Semaphore};

const PREFIX: &str = "child:";
const CHUNK_TIMEOUT: Duration = Duration::from_secs(60);
/// Child は全体の照合と書き出しを終えてから、最後の chunk に応答する。
const LAST_TIMEOUT: Duration = Duration::from_secs(600);
const REMOVE_TIMEOUT: Duration = Duration::from_secs(30);
const BUSY_DELAY: Duration = Duration::from_millis(500);
/// `busy` / `unavailable` を待つ回数。合わせて約 1 分。
const BUSY_RETRIES: u32 = 120;

/// 行の `machine` が Child なら、その名前。
pub(crate) fn child_of(machine: &str) -> Option<&str> {
    machine.strip_prefix(PREFIX)
}

/// この Child に添付できないときの、利用者向けの文 (決定 3)。
pub(crate) fn refusal(hub: &ChildHub, child: &str) -> Option<String> {
    match hub.child_feature(child, wire::FEATURE) {
        ChildFeature::Offline => Some(format!("{child} is offline.")),
        ChildFeature::Supported
            if hub.child_feature(child, wire::REMOVE_FEATURE) == ChildFeature::Supported =>
        {
            None
        }
        _ if hub.child_feature(child, wire::REMOVE_FEATURE) == ChildFeature::Supported => {
            Some(format!(
                "{child} does not accept files. Turn on \"Receive files from the Host\" in its settings."
            ))
        }
        _ => Some(format!("Update the Child app on {child} to attach files.")),
    }
}

/// 送り出しに失敗した理由。`reason` は Child の種類の語か、Host 側の事情を表す語。
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Failed {
    pub reason: String,
    /// 画面に出す英語の文。
    pub message: String,
}

fn fail(reason: &str, message: impl Into<String>) -> Failed {
    Failed {
        reason: reason.into(),
        message: message.into(),
    }
}

struct Transfer {
    child: String,
    sent: AtomicU64,
    cancelled: AtomicBool,
    state: Mutex<Progress>,
}

#[derive(Default)]
struct Progress {
    /// task が終わった。以後、Child の片付けは取り消す側がする。
    finished: bool,
    failure: Option<Failed>,
}

#[derive(Default)]
pub(crate) struct Deliveries {
    links: OnceLock<(Arc<ChildHub>, Arc<WorkGauge>)>,
    transfers: Mutex<HashMap<String, Arc<Transfer>>>,
    /// 行を `delivering` にしている途中で、task をまだ登録していないもの。
    starting: Mutex<HashMap<String, usize>>,
    /// Child ごとの同時数。空きを待つ送り出しは `sent` が 0 のまま。
    slots: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl Deliveries {
    /// 進んでいる (か空きを待っている) 送り出しの行。期限の掃除で消さない。
    pub(super) fn active(&self) -> Vec<String> {
        self.transfers
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, transfer)| !transfer.state.lock().unwrap().finished)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// この行を進めている task があるか (始める途中を含む)。
    fn is_active(&self, id: &str) -> bool {
        self.starting.lock().unwrap().contains_key(id)
            || self
                .transfers
                .lock()
                .unwrap()
                .get(id)
                .is_some_and(|transfer| !transfer.state.lock().unwrap().finished)
    }

    fn hub(&self) -> Option<Arc<ChildHub>> {
        self.links.get().map(|(hub, _)| hub.clone())
    }

    fn slot(&self, child: &str) -> Arc<Semaphore> {
        self.slots
            .lock()
            .unwrap()
            .entry(child.to_owned())
            .or_insert_with(|| Arc::new(Semaphore::new(wire::MAX_TRANSFERS)))
            .clone()
    }

    /// 消した行の分を片付ける。進んでいる送り出しは、応答を待ってから task が `file_remove` を送る。
    /// つながっていない Child の分は、Child の期限に任せる。
    pub(super) fn discard(&self, rows: &[FileRecord]) {
        let mut transfers = self.transfers.lock().unwrap();
        for row in rows {
            let Some(child) = child_of(&row.machine) else {
                continue;
            };
            if let Some(transfer) = transfers.remove(&row.id) {
                let state = transfer.state.lock().unwrap();
                transfer.cancelled.store(true, Ordering::SeqCst);
                if !state.finished {
                    continue;
                }
            }
            if let Some(hub) = self.hub() {
                let (child, id) = (child.to_owned(), row.id.clone());
                tokio::spawn(async move { remove_on_child(&hub, &child, &id).await });
            }
        }
    }
}

/// 行を `delivering` にしてから task を登録するまで持つ印。持つ間は、置き去りの行とみなさない。
pub(crate) struct Starting<'a> {
    deliveries: &'a Deliveries,
    id: String,
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        let mut starting = self.deliveries.starting.lock().unwrap();
        if let Some(count) = starting.get_mut(&self.id) {
            *count -= 1;
            if *count == 0 {
                starting.remove(&self.id);
            }
        }
    }
}

/// `file-remove/1` のある接続中の Child から消す。失敗は記録だけする。
async fn remove_on_child(hub: &Arc<ChildHub>, child: &str, id: &str) {
    if hub.child_feature(child, wire::REMOVE_FEATURE) != ChildFeature::Supported {
        return;
    }
    let reply = hub
        .request_control_typed(
            child,
            wire::REMOVE,
            json!(wire::RemoveRequest { id: id.to_owned() }),
            REMOVE_TIMEOUT,
            Some(wire::REMOVE_CANCEL),
        )
        .await;
    match reply {
        Ok((kind, _)) if kind == wire::REMOVE_RESULT => {}
        Ok((kind, _)) => tracing::warn!(child, kind, "a Child could not remove a file"),
        Err(error) => tracing::warn!(child, %error, "removing a file from a Child failed"),
    }
}

/// 送り出し 1 件に要るもの。
struct Job {
    hub: Arc<ChildHub>,
    work: Arc<WorkGauge>,
    id: String,
    name: String,
    size: u64,
    sha256: String,
    transfer: Arc<Transfer>,
}

enum Stopped {
    /// 行が消されたので、何も残さない。
    Cancelled,
    Failed(Failed),
    /// Child は受け取ったが、台帳に書けたか分からない。書けていた場合に備えて、Child の分は消さない
    /// (送り直すと `exists` になり、そこで消して送る)。
    Unrecorded,
}

impl From<Failed> for Stopped {
    fn from(failed: Failed) -> Self {
        Self::Failed(failed)
    }
}

impl Job {
    fn child(&self) -> &str {
        &self.transfer.child
    }

    /// Host が再起動か更新を待っている。chunk の区切りで止めて、待たせない (Retry で最初から送る)。
    fn check_restarting(&self) -> Result<(), Stopped> {
        if self.work.is_draining() || self.work.update_waiting() {
            return Err(restarting().into());
        }
        Ok(())
    }

    fn check(&self) -> Result<(), Stopped> {
        self.check_cancelled()?;
        self.check_restarting()?;
        if self.hub.child_feature(self.child(), wire::FEATURE) == ChildFeature::Offline {
            return Err(self.disconnected().into());
        }
        // 受け取りを切った Child には、次の chunk を送らない。
        match refusal(&self.hub, self.child()) {
            None => Ok(()),
            Some(message) => Err(fail("unavailable", message).into()),
        }
    }

    fn check_cancelled(&self) -> Result<(), Stopped> {
        if self.transfer.cancelled.load(Ordering::SeqCst) {
            return Err(Stopped::Cancelled);
        }
        Ok(())
    }

    fn disconnected(&self) -> Failed {
        fail(
            "disconnected",
            format!("{} disconnected. Retry when it is back.", self.child()),
        )
    }

    /// 全体を送り、Child の上の path を返す。
    async fn send(&self, host_path: &std::path::Path) -> Result<String, Stopped> {
        let lost = |error: std::io::Error| {
            tracing::warn!(%error, "reading a file to send to a Child failed");
            fail(
                "storage",
                "The Host could not read this file. Attach it again.",
            )
        };
        let mut file = tokio::fs::File::open(host_path).await.map_err(lost)?;
        let mut offset = 0_u64;
        let mut chunk = Vec::new();
        let (mut busy, mut restarted) = (0, false);
        loop {
            self.check()?;
            let length = usize::try_from((self.size - offset).min(wire::CHUNK_BYTES as u64))
                .expect("chunk length");
            // 送り直すときは、読んだ chunk をそのまま使う。
            if chunk.len() != length || length == 0 {
                chunk.resize(length, 0);
                file.read_exact(&mut chunk).await.map_err(lost)?;
            }
            let end = offset + length as u64;
            let last = end == self.size;
            let request = wire::PutRequest {
                id: self.id.clone(),
                name: self.name.clone(),
                size: self.size,
                sha256: self.sha256.clone(),
                offset,
                data: base64::engine::general_purpose::STANDARD.encode(&chunk),
                last,
            };
            let reply = self
                .hub
                .request_control_typed(
                    self.child(),
                    wire::PUT,
                    json!(request),
                    if last { LAST_TIMEOUT } else { CHUNK_TIMEOUT },
                    Some(wire::PUT_CANCEL),
                )
                .await;
            let (kind, payload) = match reply {
                Ok(reply) => reply,
                Err(error) => {
                    tracing::warn!(child = self.child(), %error, "sending a file to a Child failed");
                    self.check_cancelled()?;
                    return Err(match error {
                        kotoyose_runtime::RuntimeError::Timeout => fail(
                            "timeout",
                            format!("{} did not answer in time. Retry.", self.child()),
                        ),
                        _ => self.disconnected(),
                    }
                    .into());
                }
            };
            if kind == wire::PUT_ERROR {
                let failure = parse::<wire::Failure>(payload, self.child())?;
                match failure.reason {
                    wire::FailureReason::Busy | wire::FailureReason::Unavailable
                        if busy < BUSY_RETRIES =>
                    {
                        busy += 1;
                        tokio::time::sleep(BUSY_DELAY).await;
                        continue;
                    }
                    // 最後の応答を失った後の送り直し。受け取り終えた分を消して、最初から送る。
                    wire::FailureReason::Exists if !restarted => {
                        remove_on_child(&self.hub, self.child(), &self.id).await;
                    }
                    wire::FailureReason::OffsetMismatch if !restarted => {}
                    reason => {
                        let word = serde_json::to_value(reason).ok();
                        return Err(fail(
                            word.as_ref().and_then(Value::as_str).unwrap_or("other"),
                            failure.message,
                        )
                        .into());
                    }
                }
                restarted = true;
                offset = 0;
                chunk.clear();
                file = tokio::fs::File::open(host_path).await.map_err(lost)?;
                self.transfer.sent.store(0, Ordering::SeqCst);
                continue;
            }
            if kind != wire::PUT_RESULT {
                return Err(unexpected(self.child()).into());
            }
            let result = parse::<wire::PutResult>(payload, self.child())?;
            if result.id != self.id || result.received != end {
                return Err(unexpected(self.child()).into());
            }
            offset = end;
            chunk.clear();
            busy = 0;
            self.transfer.sent.store(offset, Ordering::SeqCst);
            if last {
                return match result.path.filter(|path| !path.is_empty()) {
                    Some(path) => Ok(path),
                    None => Err(unexpected(self.child()).into()),
                };
            }
        }
    }
}

fn restarting() -> Failed {
    fail("restarting", "The Host is restarting. Retry in a moment.")
}

fn parse<T: serde::de::DeserializeOwned>(payload: Value, child: &str) -> Result<T, Failed> {
    serde_json::from_value(payload).map_err(|_| unexpected(child))
}

fn unexpected(child: &str) -> Failed {
    fail(
        "other",
        format!("{child} sent an unexpected reply. Update the Child app and retry."),
    )
}

impl FileInbox {
    /// Child への送り出しに使う接続と作業の数え方を渡す。`AppState` を組むときに 1 回だけ呼ぶ。
    pub(crate) fn connect(&self, hub: Arc<ChildHub>, work: Arc<WorkGauge>) {
        let _ = self.deliveries.links.set((hub, work));
    }

    /// `delivering` の行の送り出しを始める。始められない事情は、行を `failed` にして残す。
    ///
    /// 行を `delivering` にした呼び出し (`complete` と Retry) だけが 1 回呼ぶ。前の task が残っていても、
    /// 台帳を書き終えた後なので置き換えてよい。
    pub(crate) async fn deliver(
        self: &Arc<Self>,
        sessions: Arc<SessionRepository>,
        row: FileRecord,
    ) {
        let (Some(child), Some((hub, work))) =
            (child_of(&row.machine), self.deliveries.links.get())
        else {
            return;
        };
        let transfer = Arc::new(Transfer {
            child: child.to_owned(),
            sent: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
            state: Mutex::default(),
        });
        self.deliveries
            .transfers
            .lock()
            .unwrap()
            .insert(row.id.clone(), transfer.clone());
        // 登録の前に行が消されていたら、`discard` はこの送り出しを見ていないのでここで止める。
        // 読めないときは進める (消えていれば台帳に書くところで分かる。止めると task の無い行が残る)。
        if matches!(
            sessions.get_file(&row.owner, &row.id).await,
            Ok(current) if current.as_ref().is_none_or(|row| row.state != FileState::Delivering)
        ) {
            let mut transfers = self.deliveries.transfers.lock().unwrap();
            if transfers
                .get(&row.id)
                .is_some_and(|current| Arc::ptr_eq(current, &transfer))
            {
                transfers.remove(&row.id);
            }
            return;
        }
        let job = Job {
            hub: hub.clone(),
            work: work.clone(),
            id: row.id.clone(),
            name: row.name.clone(),
            size: u64::try_from(row.size).unwrap_or(0),
            sha256: row.sha256.clone().unwrap_or_default(),
            transfer,
        };
        let inbox = self.clone();
        tokio::spawn(async move { inbox.run(sessions, job).await });
    }

    async fn run(&self, sessions: Arc<SessionRepository>, job: Job) {
        match self.transfer(&sessions, &job).await {
            Ok(()) => {
                let mut transfers = self.deliveries.transfers.lock().unwrap();
                if transfers
                    .get(&job.id)
                    .is_some_and(|current| Arc::ptr_eq(current, &job.transfer))
                {
                    transfers.remove(&job.id);
                }
            }
            Err(stopped) => {
                // 受け取り途中を残さない。応答を受け取るか取り消した後なので、送ってよい。
                if !matches!(stopped, Stopped::Unrecorded) {
                    remove_on_child(&job.hub, job.child(), &job.id).await;
                }
                let failed = match stopped {
                    Stopped::Failed(failed) => Some(failed),
                    Stopped::Cancelled => None,
                    Stopped::Unrecorded => Some(fail(
                        "storage",
                        "The Host could not record the delivery. Retry.",
                    )),
                };
                let cancelled = {
                    let mut state = job.transfer.state.lock().unwrap();
                    state.finished = true;
                    state.failure = failed.clone();
                    job.transfer.cancelled.load(Ordering::SeqCst)
                };
                if failed.is_some()
                    && !cancelled
                    && let Err(error) = sessions
                        .set_file_state(&job.id, FileState::Delivering, FileState::Failed)
                        .await
                {
                    tracing::warn!(%error, "recording a failed delivery failed");
                }
            }
        }
    }

    async fn transfer(&self, sessions: &SessionRepository, job: &Job) -> Result<(), Stopped> {
        // 作業に数えて、chunk の途中で再起動が切らないようにする。再起動を待たせるのは次の区切りまで。
        let _work: WorkGuard = job.work.enter().map_err(|_| restarting())?;
        let slot = self.deliveries.slot(job.child());
        let _permit = slot.acquire().await.map_err(|_| restarting())?;
        job.check()?;
        let host = self.host_copy(sessions, &job.id, &job.name, job.size).await;
        let Some(host) = host else {
            return Err(fail(
                "storage",
                "The Host no longer has this file. Attach it again.",
            )
            .into());
        };
        let path = job.send(&host).await?;
        match sessions.file_delivered(&job.id, &path, Utc::now()).await {
            Ok(true) => {
                self.drop_host_copy(sessions, &job.id).await;
                Ok(())
            }
            // 送っている間に行が消えた。
            Ok(false) => Err(Stopped::Cancelled),
            Err(error) => {
                tracing::warn!(%error, "recording a delivered file failed");
                Err(Stopped::Unrecorded)
            }
        }
    }

    /// 行を `delivering` にして `deliver` を呼ぶ側が、その間持つ。
    pub(crate) fn starting(&self, id: &str) -> Starting<'_> {
        *self
            .deliveries
            .starting
            .lock()
            .unwrap()
            .entry(id.to_owned())
            .or_default() += 1;
        Starting {
            deliveries: &self.deliveries,
            id: id.to_owned(),
        }
    }

    /// 進めている task が無いのに `delivering` のままの行 (結末を台帳に書けなかったなど) を `failed` にして、
    /// 送り直せるようにする。
    pub(crate) async fn fail_orphan(&self, sessions: &SessionRepository, row: &mut FileRecord) {
        if row.state != FileState::Delivering || self.deliveries.is_active(&row.id) {
            return;
        }
        // 読んだ後に task が終えていれば、`delivering` ではないので何も書かない。
        match sessions
            .set_file_state(&row.id, FileState::Delivering, FileState::Failed)
            .await
        {
            Ok(true) => row.state = FileState::Failed,
            Ok(false) => {
                if let Ok(Some(current)) = sessions.get_file(&row.owner, &row.id).await {
                    *row = current;
                }
            }
            Err(error) => tracing::warn!(%error, "failing an abandoned delivery failed"),
        }
    }

    /// `failed` の行を最初から送り直す。進んでいる・済んでいる行は、いまの状態を返すだけ。
    pub(crate) async fn redeliver(
        self: &Arc<Self>,
        sessions: Arc<SessionRepository>,
        owner: &str,
        id: &str,
    ) -> Result<FileState, super::UploadError> {
        let Some(mut row) = self.row(&sessions, owner, id).await? else {
            return Err(super::not_found());
        };
        let conflict = |detail: &str| {
            super::UploadError::App(AppError::new(StatusCode::CONFLICT, detail.to_owned()))
        };
        self.fail_orphan(&sessions, &mut row).await;
        match row.state {
            FileState::Receiving => return Err(conflict("This upload is not finished.")),
            FileState::Ready | FileState::Delivering => return Ok(row.state),
            FileState::Failed => {}
        }
        let size = u64::try_from(row.size).unwrap_or(0);
        if child_of(&row.machine).is_none()
            || self
                .host_copy(&sessions, &row.id, &row.name, size)
                .await
                .is_none()
        {
            return Err(conflict(
                "The Host no longer has this file. Attach it again.",
            ));
        }
        let _starting = self.starting(id);
        if sessions
            .set_file_state(id, FileState::Failed, FileState::Delivering)
            .await?
        {
            row.state = FileState::Delivering;
            self.deliver(sessions, row).await;
        }
        Ok(FileState::Delivering)
    }

    /// `GET` の `delivery`。Host 宛てには無い。
    pub(crate) fn delivery(&self, row: &FileRecord) -> Value {
        if child_of(&row.machine).is_none() {
            return Value::Null;
        }
        let transfer = self
            .deliveries
            .transfers
            .lock()
            .unwrap()
            .get(&row.id)
            .cloned();
        let sent = match row.state {
            FileState::Ready => u64::try_from(row.size).unwrap_or(0),
            _ => transfer
                .as_ref()
                .map_or(0, |transfer| transfer.sent.load(Ordering::SeqCst)),
        };
        let child = child_of(&row.machine).unwrap_or_default();
        let failure = (row.state == FileState::Failed).then(|| {
            if row.is_lost() {
                return fail(
                    "gone",
                    format!("{child} no longer has this file. Attach it again."),
                );
            }
            transfer
                .and_then(|transfer| transfer.state.lock().unwrap().failure.clone())
                .unwrap_or_else(|| {
                    fail(
                        "interrupted",
                        format!("The transfer to {child} was interrupted. Retry."),
                    )
                })
        });
        json!({ "sent": sent, "failure": failure })
    }

    /// この行がその Child で使える (`ready`) なら、Child の上の path。
    ///
    /// Child が自分の期限で消した後は分からないので、使う側は Child の失敗も扱うこと。
    pub(crate) async fn child_copy(
        &self,
        sessions: &SessionRepository,
        record: &FileRecord,
        child: &str,
    ) -> Option<String> {
        if child_of(&record.machine) != Some(child) || record.state != FileState::Ready {
            return None;
        }
        let root = self.root(sessions).await.ok()?;
        (record.inbox == root.id()).then(|| record.path.clone())?
    }
}
