//! Host の置き場から Child への送り出し (直接渡しの行は Child への確かめの依頼) と、Child に送ったものの片付け。
//!
//! 送る側の約束は `kotoyose_protocol::file_transfer` の説明のとおり。転送はファイルごとの task で、turn と
//! mTLS の読み手を止めない。進みと失敗の理由はメモリだけに持つ (再起動で `delivering` は `failed` になる)。
//!
//! 順序の約束: Child の path を台帳に入れて `ready` にしてから、Host の実体を消す。逆だと、間で落ちたときに
//! どこにも実体が無いまま `ready` になる行ができる。消し損ねた実体は掃除が拾う。

use super::FileInbox;
use crate::{
    child_hub::{ChildHub, ChildLink},
    error::AppError,
    work_gauge::{WorkGauge, WorkGuard},
};
use axum::http::StatusCode;
use base64::Engine as _;
use chrono::Utc;
use kotoyose_protocol::{file_adopt, file_transfer as wire};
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
/// 最初の chunk の `busy` を待つ長さ。Child の同時数の枠は、直接渡しの受け口など、先に始めた分が終わるまで
/// 空かない。
const FIRST_BUSY_WAIT: Duration = Duration::from_secs(600);
/// 直接渡しの確かめを待つ間に、取り消しと再起動を見る間隔。
const STOP_POLL: Duration = Duration::from_millis(100);
/// Child が返す path の長さの上限。
const MAX_PATH_BYTES: usize = 4096;

/// 行の `machine` が Child なら、その名前。
pub(crate) fn child_of(machine: &str) -> Option<&str> {
    machine.strip_prefix(PREFIX)
}

/// この Child に添付できないときの、利用者向けの文 (決定 3)。
pub(crate) fn refusal(link: Option<&ChildLink>, child: &str) -> Option<String> {
    let Some(link) = link else {
        return Some(format!("{child} is offline."));
    };
    // 身元の分からない接続は、後で同じ相手か確かめられないので送らない。
    if link.identity.is_empty() {
        return Some(format!(
            "{child} cannot be identified. Register it again to attach files."
        ));
    }
    match (link.has(wire::FEATURE), link.has(wire::REMOVE_FEATURE)) {
        (true, true) => None,
        (false, true) => Some(format!(
            "{child} does not accept files. Turn on \"Receive files from the Host\" in its settings."
        )),
        _ => Some(format!("Update the Child app on {child} to attach files.")),
    }
}

/// この接続の相手が、行の身元の機械か。身元の無い行はどの機械でもない。
pub(crate) fn same_computer(link: &ChildLink, identity: &str) -> bool {
    !identity.is_empty() && link.identity == identity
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

/// 同じ名前が別の身元で登録されたか、行に身元が無い。
fn replaced(child: &str) -> Failed {
    fail(
        "replaced",
        format!(
            "{child} was registered again after this file was attached, so it may be a different computer. Attach the file again."
        ),
    )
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
    /// 試験だけが短くする、Child の応答を待つ時間。
    #[cfg(test)]
    reply_timeout: OnceLock<Duration>,
    /// 試験だけが短くする、`busy` を待つ間隔と最初の chunk の上限。
    #[cfg(test)]
    busy_waits: OnceLock<(Duration, Duration)>,
    /// 試験だけが使う、受け取った分を台帳に書けなかったことにする印。
    #[cfg(test)]
    unrecorded: AtomicBool,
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

    pub(super) fn hub(&self) -> Option<Arc<ChildHub>> {
        self.links.get().map(|(hub, _)| hub.clone())
    }

    pub(super) fn reply_timeout(&self, default: Duration) -> Duration {
        #[cfg(test)]
        if let Some(timeout) = self.reply_timeout.get() {
            return *timeout;
        }
        default
    }

    /// `busy` を待つ間隔と、最初の chunk で待つ上限。
    fn busy_waits(&self) -> (Duration, Duration) {
        #[cfg(test)]
        if let Some(waits) = self.busy_waits.get() {
            return *waits;
        }
        (BUSY_DELAY, FIRST_BUSY_WAIT)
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
                let (child, identity) = (child.to_owned(), row.identity.clone());
                let id = row.id.clone();
                tokio::spawn(async move { remove_on_child(&hub, &child, &identity, &id).await });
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

/// 接続中の Child が行の身元の機械なら、そこから消す。違う機械や切れている相手の分は Child の期限に任せる。
async fn remove_on_child(hub: &Arc<ChildHub>, child: &str, identity: &str, id: &str) {
    if let Some(link) = hub.child_link(child)
        && same_computer(&link, identity)
    {
        remove_over(hub, &link, id).await;
    }
}

/// `file-remove/1` のある接続から消す。失敗は記録だけする。
async fn remove_over(hub: &Arc<ChildHub>, link: &ChildLink, id: &str) {
    if !link.has(wire::REMOVE_FEATURE) {
        return;
    }
    let child = link.name.as_str();
    let reply = hub
        .request_control_on(
            link,
            wire::REMOVE,
            json!(wire::RemoveRequest { id: id.to_owned() }),
            REMOVE_TIMEOUT,
            wire::REMOVE_CANCEL,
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
    /// 行に残した、送り先の身元。
    identity: String,
    chunk_timeout: Duration,
    last_timeout: Duration,
    busy_delay: Duration,
    first_busy_wait: Duration,
    /// 直接渡しの行。Host の実体を送らず、Child に置かれた分の確かめを頼む。
    direct: bool,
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

/// task の終わりを記録し、行が消されていたかを返す。
///
/// `discard` は同じ錠の中で取り消しを立てて終わりを読むので、片付けはどちらか一方がする。
fn finish(transfer: &Transfer, failure: Option<Failed>) -> bool {
    let mut state = transfer.state.lock().unwrap();
    state.finished = true;
    state.failure = failure;
    transfer.cancelled.load(Ordering::SeqCst)
}

impl Job {
    fn child(&self) -> &str {
        &self.transfer.child
    }

    async fn remove(&self) {
        remove_on_child(&self.hub, self.child(), &self.identity, &self.id).await;
    }

    /// Host が再起動か更新を待っている。chunk の区切りで止めて、待たせない (Retry で最初から送る)。
    fn check_restarting(&self) -> Result<(), Stopped> {
        if self.work.is_draining() || self.work.update_waiting() {
            return Err(restarting().into());
        }
        Ok(())
    }

    /// 始めたときの接続が続いていること。替わった接続は、同じ名前でも別の機械のことがある。
    fn check(&self, link: &ChildLink) -> Result<(), Stopped> {
        self.check_cancelled()?;
        self.check_restarting()?;
        let current = self.hub.child_link(self.child());
        let Some(current) = current.filter(|current| current.same_connection(link)) else {
            return Err(self.disconnected().into());
        };
        // 受け取りを切った Child には、次の chunk を送らない。
        if let Some(message) = refusal(Some(&current), self.child()) {
            return Err(fail("unavailable", message).into());
        }
        if self.direct && !current.has(file_adopt::FEATURE) {
            let message = format!("Update the Child app on {} to attach files.", self.child());
            return Err(fail("unavailable", message).into());
        }
        Ok(())
    }

    /// `link` の接続に要求を 1 件送る。
    async fn request(
        &self,
        link: &ChildLink,
        kind: &str,
        payload: Value,
        timeout: Duration,
        cancel: &str,
    ) -> Result<(String, Value), Stopped> {
        let reply = self
            .hub
            .request_control_on(link, kind, payload, timeout, cancel)
            .await;
        match reply {
            Ok(reply) => Ok(reply),
            Err(error) => {
                self.check_cancelled()?;
                Err(self.unanswered(&error))
            }
        }
    }

    fn unanswered(&self, error: &kotoyose_runtime::RuntimeError) -> Stopped {
        tracing::warn!(child = self.child(), %error, "sending a file to a Child failed");
        match error {
            kotoyose_runtime::RuntimeError::Timeout => fail(
                "timeout",
                format!("{} did not answer in time. Retry.", self.child()),
            ),
            _ => self.disconnected(),
        }
        .into()
    }

    /// 行が消されるか、Host が再起動か更新を待ち始めたら終わる。
    async fn stop_requested(&self) {
        while self.check_cancelled().is_ok() && self.check_restarting().is_ok() {
            tokio::time::sleep(STOP_POLL).await;
        }
    }

    /// 直接渡しのファイルを確かめて受け取らせ、Child の上の path を返す。応答を失っても送り直さない
    /// (受け取り終えていれば、呼び出し側の `file_remove` が消す)。
    async fn adopt(&self, link: &ChildLink) -> Result<String, Stopped> {
        let request = file_adopt::AdoptRequest {
            id: self.id.clone(),
            name: self.name.clone(),
            size: self.size,
            sha256: self.sha256.clone(),
        };
        let mut retries = 0;
        loop {
            self.check(link)?;
            // 確かめは長くかかりうるので、取り消しと再起動が来たら `file_adopt_cancel` を送ってやめる。
            let reply = self
                .hub
                .request_control_until(
                    link,
                    file_adopt::ADOPT,
                    json!(request),
                    self.last_timeout,
                    file_adopt::ADOPT_CANCEL,
                    self.stop_requested(),
                )
                .await;
            let (kind, payload) = match reply {
                Ok(reply) => reply,
                Err(error) => {
                    self.check_cancelled()?;
                    self.check_restarting()?;
                    return Err(self.unanswered(&error));
                }
            };
            if kind == file_adopt::ADOPT_ERROR {
                let failure = parse::<wire::Failure>(payload, self.child())?;
                // `unavailable` は Child が処理に入る前の断り。ほかの断りでは受け口も終わっている。
                if failure.reason == wire::FailureReason::Unavailable && retries < BUSY_RETRIES {
                    retries += 1;
                    tokio::time::sleep(self.busy_delay).await;
                    continue;
                }
                return Err(refused(failure).into());
            }
            if kind != file_adopt::ADOPT_RESULT {
                return Err(unexpected(self.child()).into());
            }
            let result = parse::<file_adopt::AdoptResult>(payload, self.child())?;
            if result.id != self.id || !published_path(&result.path, &self.id, &self.name) {
                return Err(unexpected(self.child()).into());
            }
            return Ok(result.path);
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

    /// 全体を `link` の接続に送り、Child の上の path を返す。
    async fn send(&self, link: &ChildLink, host_path: &std::path::Path) -> Result<String, Stopped> {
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
        let mut first_busy = None;
        loop {
            self.check(link)?;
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
            let timeout = if last {
                self.last_timeout
            } else {
                self.chunk_timeout
            };
            let (kind, payload) = self
                .request(link, wire::PUT, json!(request), timeout, wire::PUT_CANCEL)
                .await?;
            if kind == wire::PUT_ERROR {
                let failure = parse::<wire::Failure>(payload, self.child())?;
                match failure.reason {
                    // まだ何も送っていないので、枠が空くまで長く待つ。区切りごとの `check` が取り消しと
                    // 再起動を見る。
                    wire::FailureReason::Busy if offset == 0 => {
                        let since = *first_busy.get_or_insert_with(tokio::time::Instant::now);
                        if since.elapsed() >= self.first_busy_wait {
                            return Err(refused(failure).into());
                        }
                        tokio::time::sleep(self.busy_delay).await;
                        continue;
                    }
                    wire::FailureReason::Busy | wire::FailureReason::Unavailable
                        if busy < BUSY_RETRIES =>
                    {
                        busy += 1;
                        tokio::time::sleep(self.busy_delay).await;
                        continue;
                    }
                    // 最後の応答を失った後の送り直し。受け取り終えた分を消して、最初から送る。
                    wire::FailureReason::Exists if !restarted => {
                        remove_over(&self.hub, link, &self.id).await;
                    }
                    wire::FailureReason::OffsetMismatch if !restarted => {}
                    _ => return Err(refused(failure).into()),
                }
                restarted = true;
                first_busy = None;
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
                let published = |path: &String| published_path(path, &self.id, &self.name);
                return match result.path.filter(published) {
                    Some(path) => Ok(path),
                    None => Err(unexpected(self.child()).into()),
                };
            }
        }
    }
}

/// Child が返した path は agent に渡す文に載るので、受け取り場の `<id>/<name>` で終わる形だけを受ける。
fn published_path(path: &str, id: &str, name: &str) -> bool {
    let mut parts = path.rsplit(['/', '\\']);
    path.len() <= MAX_PATH_BYTES
        && !path.chars().any(char::is_control)
        && parts.next() == Some(name)
        && parts.next() == Some(id)
}

fn restarting() -> Failed {
    fail("restarting", "The Host is restarting. Retry in a moment.")
}

fn parse<T: serde::de::DeserializeOwned>(payload: Value, child: &str) -> Result<T, Failed> {
    serde_json::from_value(payload).map_err(|_| unexpected(child))
}

/// Child が返した失敗を、画面に出す理由にする。
fn refused(failure: wire::Failure) -> Failed {
    let word = serde_json::to_value(failure.reason).ok();
    fail(
        word.as_ref().and_then(Value::as_str).unwrap_or("other"),
        failure.message,
    )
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
            let cancelled = finish(&transfer, None);
            self.untrack(&row.id, &transfer);
            // `discard` が片付けをこの送り出しに任せていた。前の回の分が Child に残っていることがある。
            if cancelled {
                remove_on_child(hub, child, &row.identity, &row.id).await;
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
            identity: row.identity.clone(),
            chunk_timeout: self.deliveries.reply_timeout(CHUNK_TIMEOUT),
            last_timeout: self.deliveries.reply_timeout(LAST_TIMEOUT),
            busy_delay: self.deliveries.busy_waits().0,
            first_busy_wait: self.deliveries.busy_waits().1,
            direct: row.direct,
            transfer,
        };
        let inbox = self.clone();
        tokio::spawn(async move { inbox.run(sessions, job).await });
    }

    async fn run(&self, sessions: Arc<SessionRepository>, job: Job) {
        match self.transfer(&sessions, &job).await {
            Ok(()) => {
                let cancelled = finish(&job.transfer, None);
                self.untrack(&job.id, &job.transfer);
                // 終わる間際に行が消された。`discard` は片付けをこの task に任せている。
                if cancelled {
                    job.remove().await;
                }
            }
            Err(stopped) => {
                // 受け取り途中を残さない。応答を受け取るか取り消した後なので、送ってよい。
                let unrecorded = matches!(stopped, Stopped::Unrecorded);
                if !unrecorded {
                    job.remove().await;
                }
                let failed = match stopped {
                    Stopped::Failed(failed) => Some(failed),
                    Stopped::Cancelled => None,
                    Stopped::Unrecorded => Some(fail(
                        "storage",
                        "The Host could not record the delivery. Retry.",
                    )),
                };
                // 直接渡しの失敗は、画面が何も言わずに Host 経由へ替える。ここに残さないと理由が分からない。
                if job.direct
                    && let Some(failed) = &failed
                {
                    tracing::warn!(
                        child = job.child(),
                        reason = failed.reason,
                        detail = failed.message,
                        "a Child could not take a file the desktop app placed"
                    );
                }
                let cancelled = finish(&job.transfer, failed.clone());
                // 台帳に書けたか分からないまま行が消された。残していた分を消す。
                if unrecorded && cancelled {
                    job.remove().await;
                }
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
        // 直接渡しは中身を送らない。Child は受け口を作る時点で同時数に数えている。
        let slot = (!job.direct).then(|| self.deliveries.slot(job.child()));
        let _permit = match &slot {
            Some(slot) => Some(slot.acquire().await.map_err(|_| restarting())?),
            None => None,
        };
        job.check_cancelled()?;
        job.check_restarting()?;
        // 接続はここで 1 回だけ選び、chunk はすべてこの接続に送る。名前で送り直さない。
        let Some(link) = job.hub.child_link(job.child()) else {
            return Err(job.disconnected().into());
        };
        if !same_computer(&link, &job.identity) {
            return Err(replaced(job.child()).into());
        }
        job.check(&link)?;
        let path = if job.direct {
            job.adopt(&link).await?
        } else {
            let host = self.host_copy(sessions, &job.id, &job.name, job.size).await;
            let Some(host) = host else {
                return Err(fail(
                    "storage",
                    "The Host no longer has this file. Attach it again.",
                )
                .into());
            };
            job.send(&link, &host).await?
        };
        #[cfg(test)]
        if self.deliveries.unrecorded.load(Ordering::SeqCst) {
            return Err(Stopped::Unrecorded);
        }
        match sessions.file_delivered(&job.id, &path, Utc::now()).await {
            Ok(true) => {
                if !job.direct {
                    self.drop_host_copy(sessions, &job.id).await;
                }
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

    #[cfg(test)]
    pub(crate) fn set_reply_timeout(&self, timeout: Duration) {
        let _ = self.deliveries.reply_timeout.set(timeout);
    }

    #[cfg(test)]
    pub(crate) fn set_busy_waits(&self, delay: Duration, first: Duration) {
        let _ = self.deliveries.busy_waits.set((delay, first));
    }

    #[cfg(test)]
    pub(crate) fn fail_recording(&self) {
        self.deliveries.unrecorded.store(true, Ordering::SeqCst);
    }

    /// 送り出しの記録が残っているか (失敗したものは、行を消すか送り直すまで残る)。
    #[cfg(test)]
    pub(crate) fn tracks_delivery(&self, id: &str) -> bool {
        self.deliveries.transfers.lock().unwrap().contains_key(id)
    }

    /// 消した行の片付けだけを呼ぶ。実体の錠を握ったまま、送り終わりと削除を重ねるため。
    #[cfg(test)]
    pub(crate) fn discard_delivery(&self, row: &FileRecord) {
        self.deliveries.discard(std::slice::from_ref(row));
    }

    /// この送り出しの記録を外す。送り直しが置き換えていれば、触らない。
    fn untrack(&self, id: &str, transfer: &Arc<Transfer>) {
        let mut transfers = self.deliveries.transfers.lock().unwrap();
        if transfers
            .get(id)
            .is_some_and(|current| Arc::ptr_eq(current, transfer))
        {
            transfers.remove(id);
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
        if row.direct {
            return Err(conflict(
                "The Host has no copy of this file. Attach it again.",
            ));
        }
        self.fail_orphan(&sessions, &mut row).await;
        match row.state {
            FileState::Receiving => return Err(conflict("This upload is not finished.")),
            FileState::Ready | FileState::Delivering => return Ok(row.state),
            FileState::Failed => {}
        }
        // 切れている間は送り出しの側で確かめる。
        if let Some(child) = child_of(&row.machine)
            && (row.identity.is_empty()
                || self
                    .deliveries
                    .hub()
                    .and_then(|hub| hub.child_link(child))
                    .is_some_and(|link| !same_computer(&link, &row.identity)))
        {
            return Err(conflict(&replaced(child).message));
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
                    // 直接渡しは Host に実体が無いので、送り直せない。
                    let next = if row.direct {
                        "Attach it again."
                    } else {
                        "Retry."
                    };
                    fail(
                        "interrupted",
                        format!("The transfer to {child} was interrupted. {next}"),
                    )
                })
        });
        json!({ "sent": sent, "failure": failure })
    }

    /// この行がいま使える (`ready` で、接続中の Child が送った先の機械) なら、Child の上の path。
    ///
    /// Child が自分の期限で消した後は分からないので、使う側は Child の失敗も扱うこと。
    pub(crate) async fn child_copy(
        &self,
        sessions: &SessionRepository,
        record: &FileRecord,
        child: &str,
    ) -> Option<String> {
        let link = self.deliveries.hub()?.child_link(child)?;
        if !same_computer(&link, &record.identity) {
            return None;
        }
        self.sent_copy(sessions, record, child).await
    }

    /// この行がその名前の Child に送り終えてあるなら、そのときの path。身元は見ない。
    ///
    /// 登録し直した機械が同じ機械かは分からず、Child の受け取った分は登録し直しても残る。会話の履歴の
    /// path を読ませてよいかの判定にだけ使い、ファイルを渡すのには使わない。
    pub(crate) async fn sent_copy(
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

#[cfg(test)]
mod tests {
    use super::published_path;

    #[test]
    fn only_a_published_path_is_taken_from_a_child() {
        let taken = |path: &str| published_path(path, "id-1", "a b.zip");
        assert!(taken("/home/u/.local/share/kotoyose-files/id-1/a b.zip"));
        assert!(taken(
            r"C:\Users\u\AppData\Local\kotoyose-files\id-1\a b.zip"
        ));
        for path in [
            "",
            "/a b.zip",
            "/root/id-2/a b.zip",
            "/root/id-1/other.zip",
            "/root/id-1/a b.zip/",
            "/root/id-1/a b.zip\n/root/id-1/a b.zip",
            "/root\u{0}/id-1/a b.zip",
            "/root\u{7f}/id-1/a b.zip",
        ] {
            assert!(!taken(path), "{path:?}");
        }
        let long = |length: usize| format!("/{}/id-1/a b.zip", "d".repeat(length - 14));
        assert!(taken(&long(4096)));
        assert!(!taken(&long(4097)));
    }
}
