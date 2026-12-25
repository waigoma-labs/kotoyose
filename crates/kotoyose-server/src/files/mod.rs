//! 添付ファイルの受け取り (分割 upload) と、Host の置き場の後片付け。
//!
//! 台帳は `SessionRepository` の `files`、実体は `disk` の置き場にある。受け取り中の状態 (どこまで書いたか、
//! sha256 の途中) はメモリだけに持つので、再開できるのは Host が動いている間だけ。
//!
//! 順序の約束: 行を作ってから実体を作り、行を消してから実体を消す。これで「行の無い実体」は常にごみになる。
//!
//! 持ち主の約束: 置き場には id があり、台帳の行はどの置き場のものかを持つ。消すのも渡すのも、自分の置き場の
//! 行と実体だけ。持ち主を確かめられない置き場は、何も消さずに使わない。

mod deliver;
mod direct;
mod disk;

pub(crate) use deliver::{child_of, refusal, same_computer};
pub(crate) use direct::Declared;

use crate::error::AppError;
use axum::http::StatusCode;
use chrono::{DateTime, TimeDelta, Utc};
use disk::{Locked, Marker, Root, RootError};
use kotoyose_storage::{DeleteFile, FileRecord, FileState, HOST_MACHINE, SessionRepository};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

/// 1 回の PUT で受け取る最大の大きさ。
pub const CHUNK_BYTES: usize = 4 * 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;
const SWEEP_INTERVAL: Duration = Duration::from_secs(3600);

/// 上限と期限。
#[derive(Clone, Copy, Debug)]
pub struct FileLimits {
    /// 1 ファイルの大きさ。
    pub max_file_bytes: u64,
    /// Host に置くファイルの合計 (予約した大きさで数える)。
    pub max_total_bytes: u64,
    /// 同時に進む受け取りの数。
    pub max_uploads: usize,
    /// 最後に使ってから消すまで。
    pub retention: Duration,
    /// どの会話にも結び付かないものを消すまで。
    pub unlinked: Duration,
    /// これより長く次の chunk が来ない受け取りは、同時数に数えない (ページを閉じた分で塞がらないように)。
    pub idle: Duration,
    /// chunk の本文がこれより長く届かなければ打ち切る (固まった接続が同時数の枠を握り続けないように)。
    pub stall: Duration,
}

impl Default for FileLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: 2 * GIB,
            max_total_bytes: 10 * GIB,
            max_uploads: 3,
            retention: Duration::from_secs(7 * 86_400),
            unlinked: Duration::from_secs(86_400),
            idle: Duration::from_secs(120),
            stall: Duration::from_secs(120),
        }
    }
}

impl FileLimits {
    /// `KOTOYOSE_FILES_*` で変えられる。読めない値は既定にする。
    pub fn from_env() -> Self {
        let read = |name: &str| {
            let value = std::env::var(name).ok().filter(|value| !value.is_empty())?;
            let parsed = value.trim().parse::<u64>().ok().filter(|n| *n > 0);
            if parsed.is_none() {
                tracing::warn!(name, "not a positive number; using the default");
            }
            parsed
        };
        let default = Self::default();
        Self {
            max_file_bytes: read("KOTOYOSE_FILES_MAX_BYTES").unwrap_or(default.max_file_bytes),
            max_total_bytes: read("KOTOYOSE_FILES_TOTAL_BYTES").unwrap_or(default.max_total_bytes),
            max_uploads: read("KOTOYOSE_FILES_MAX_UPLOADS")
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(default.max_uploads),
            retention: read("KOTOYOSE_FILES_RETENTION_DAYS").map_or(default.retention, |days| {
                Duration::from_secs(days.min(36_500) * 86_400)
            }),
            ..default
        }
    }
}

/// `KOTOYOSE_INBOX_DIR` が無いときの、状態フォルダの下の `inbox`。
fn default_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share/kotoyose/inbox")
}

/// 受け取りの失敗。
#[derive(Debug)]
pub(crate) enum UploadError {
    App(AppError),
    /// 画面が `received` から送り直せるように、現在の位置を添える 409。
    Position {
        detail: &'static str,
        received: u64,
    },
}

impl From<AppError> for UploadError {
    fn from(error: AppError) -> Self {
        Self::App(error)
    }
}

impl From<kotoyose_storage::StorageError> for UploadError {
    fn from(error: kotoyose_storage::StorageError) -> Self {
        Self::App(error.into())
    }
}

fn failed(status: StatusCode, detail: impl Into<String>) -> UploadError {
    UploadError::App(AppError::new(status, detail))
}

fn gone() -> UploadError {
    failed(
        StatusCode::NOT_FOUND,
        "This upload is no longer available. Attach the file again.",
    )
}

fn not_found() -> UploadError {
    failed(StatusCode::NOT_FOUND, "File not found.")
}

fn busy_uploads() -> UploadError {
    failed(
        StatusCode::TOO_MANY_REQUESTS,
        "Too many uploads are running. Try again when one finishes.",
    )
}

/// 書き込みの失敗。ディスク不足は利用者が直せるので分けて伝える。
fn write_failed(error: &io::Error) -> UploadError {
    tracing::warn!(%error, "writing an uploaded file failed");
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => failed(
            StatusCode::INSUFFICIENT_STORAGE,
            "The Host does not have enough disk space for this file.",
        ),
        _ => failed(StatusCode::INTERNAL_SERVER_ERROR, "file write failed"),
    }
}

/// 受け取りの途中経過。
struct Progress {
    received: u64,
    hasher: Sha256,
    /// 完了または取り消し済み。以後は書かない。
    done: bool,
}

struct Upload {
    owner: String,
    /// 受け取りを始めた置き場。開き直して別の置き場になったら、続きは受けない。
    inbox: String,
    name: String,
    size: u64,
    /// 最後に触れた時刻と、処理中の要求の数。
    activity: Mutex<(Instant, usize)>,
    progress: Arc<tokio::sync::Mutex<Progress>>,
}

impl Upload {
    fn is_active(&self, idle: Duration) -> bool {
        let (last, running) = *self.activity.lock().unwrap();
        running > 0 || last.elapsed() < idle
    }

    fn idle_for(&self) -> Duration {
        let (last, running) = *self.activity.lock().unwrap();
        if running > 0 {
            Duration::ZERO
        } else {
            last.elapsed()
        }
    }
}

/// 要求を処理している間の印。落とすと (本文の途中で切断されても) 外れる。
pub(crate) struct Running(Arc<Upload>);

impl Running {
    fn start(upload: Arc<Upload>) -> Self {
        upload.activity.lock().unwrap().1 += 1;
        Self(upload)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut activity = self.0.activity.lock().unwrap();
        activity.0 = Instant::now();
        activity.1 -= 1;
    }
}

#[derive(Default)]
struct Slot {
    root: Option<Arc<Root>>,
    /// 前の実行の後片付けが済んだ置き場の id。
    recovered: HashSet<String>,
}

/// Host の受け取りフォルダと、受け取り中の一覧。
pub struct FileInbox {
    dir: PathBuf,
    /// `dir` が利用者の指定でなく既定の場所か。
    follows_storage: bool,
    pub(crate) limits: FileLimits,
    /// 開くには台帳の確認が要るので非同期の錠。持ったまま `root` を呼ばないこと。
    root: tokio::sync::Mutex<Slot>,
    uploads: Mutex<HashMap<String, Arc<Upload>>>,
    deliveries: deliver::Deliveries,
    /// `complete` を待っている直接渡しの行と、作った時刻。放置されたものは受け取りと同じ期限で消す。
    directs: Mutex<HashMap<String, Instant>>,
}

/// 作った受け取り。
pub(crate) struct Started {
    pub id: String,
    pub name: String,
}

/// ロックを取り、目印でこの保存先の置き場だと確かめる。確かめられないものには何もしない。
async fn open_root(
    dir: &Path,
    sessions: &SessionRepository,
) -> Result<Result<Root, RootError>, UploadError> {
    let (locked, marker) = match Locked::acquire(dir).and_then(|locked| {
        let marker = locked.marker()?;
        Ok((locked, marker))
    }) {
        Ok(found) => found,
        Err(error) => return Ok(Err(error)),
    };
    let memory = !sessions.is_persistent();
    if let Some(marker) = marker {
        // メモリ版の台帳は再起動で消えるので、登録ではなく目印の種類で見分ける。
        if marker.memory != memory || (!memory && !sessions.has_file_inbox(&marker.id).await?) {
            return Ok(Err(RootError::Foreign));
        }
        return Ok(Ok(locked.into_root(marker)));
    }
    match locked.is_empty() {
        Ok(true) => {}
        Ok(false) => return Ok(Err(RootError::NotEmpty)),
        Err(error) => return Ok(Err(error)),
    }
    let marker = Marker {
        id: uuid::Uuid::new_v4().to_string(),
        memory,
    };
    // 登録が先。目印だけがあって登録が無い置き場は、二度と使えなくなる。
    sessions.register_file_inbox(&marker.id).await?;
    Ok(locked
        .write_marker(&marker)
        .map(|()| locked.into_root(marker)))
}

impl FileInbox {
    /// 作るだけではフォルダに触れない (最初の利用か `start` で開く)。
    pub fn new(dir: PathBuf, limits: FileLimits) -> Self {
        Self {
            dir,
            follows_storage: false,
            limits,
            root: tokio::sync::Mutex::default(),
            uploads: Mutex::default(),
            deliveries: deliver::Deliveries::default(),
            directs: Mutex::default(),
        }
    }

    pub fn from_env() -> Self {
        let chosen = std::env::var_os("KOTOYOSE_INBOX_DIR").filter(|value| !value.is_empty());
        let follows_storage = chosen.is_none();
        let dir = chosen.map_or_else(default_dir, PathBuf::from);
        Self {
            follows_storage,
            ..Self::new(dir, FileLimits::from_env())
        }
    }

    /// 使える置き場。開いた直後は、前の実行の後片付けを先に済ませる (起動時に使えなければ、初めて開けた時)。
    async fn root(&self, sessions: &SessionRepository) -> Result<Arc<Root>, UploadError> {
        let mut slot = self.root.lock().await;
        let root = match slot.root.as_ref().filter(|root| root.is_intact()) {
            Some(root) => root.clone(),
            None => {
                // 開き直す前に、持っているロックを放す。
                slot.root = None;
                let root = Arc::new(self.open(sessions).await?);
                slot.root = Some(root.clone());
                root
            }
        };
        if !slot.recovered.contains(root.id()) && self.clean(sessions, &root).await {
            slot.recovered.insert(root.id().to_owned());
        }
        Ok(root)
    }

    /// 置き場を開く。既定の置き場が別の保存先のものなら、この種類の保存先のための隣の置き場を使う
    /// (保存先を切り替えた後も添付が使えるようにする)。
    async fn open(&self, sessions: &SessionRepository) -> Result<Root, UploadError> {
        let mut opened = open_root(&self.dir, sessions).await?;
        if self.follows_storage && matches!(opened, Err(RootError::Foreign)) {
            let mut name = self.dir.as_os_str().to_owned();
            name.push(format!("-{}", sessions.storage_kind().as_str()));
            opened = open_root(Path::new(&name), sessions).await?;
        }
        opened.map_err(|error| self.refused(error))
    }

    fn refused(&self, error: RootError) -> UploadError {
        let (detail, reason) = match &error {
            RootError::Busy => (
                "Another Kotoyose Host is using the upload folder. Set KOTOYOSE_INBOX_DIR to a different folder.",
                None,
            ),
            RootError::NotEmpty => (
                "The upload folder is not empty and was not created by Kotoyose. Set KOTOYOSE_INBOX_DIR to a different empty folder.",
                Some("it is not empty and has no marker"),
            ),
            RootError::Foreign => (
                "The upload folder belongs to a different Kotoyose database. Set KOTOYOSE_INBOX_DIR to a different empty folder.",
                Some("its marker is not registered in this database"),
            ),
            RootError::Unusable(reason) => (
                "The upload folder cannot be used. Check the Host log.",
                Some(reason.as_str()),
            ),
        };
        // 使っている Host がいるのは、ふつうに起こる。起動時だけ `recover` が知らせる。
        if let Some(reason) = reason {
            tracing::warn!(path = %self.dir.display(), reason, "the upload folder is not used");
        }
        failed(StatusCode::SERVICE_UNAVAILABLE, detail)
    }

    /// 前の実行の受け取り中と、期限切れ・行の無い実体を消す。受け取り中の行を消せなければ `false`。
    async fn clean(&self, sessions: &SessionRepository, root: &Arc<Root>) -> bool {
        let mut keep: Vec<String> = self.uploads.lock().unwrap().keys().cloned().collect();
        keep.extend(self.directs.lock().unwrap().keys().cloned());
        // 前の実行の送り出しは続けられない。Host の実体は残っているので、Retry で送り直せる。
        if let Err(error) = sessions
            .fail_delivering_files(root.id(), &self.deliveries.active())
            .await
        {
            tracing::warn!(%error, "failing unfinished deliveries failed");
            return false;
        }
        match sessions.remove_receiving_files(root.id(), &keep).await {
            // 直接渡しの分は、Child の受け口も消す。
            Ok(rows) => self.remove_rows(root, &rows).await,
            Err(error) => {
                tracing::warn!(%error, "removing unfinished uploads failed");
                return false;
            }
        }
        self.sweep_root(sessions, root).await;
        true
    }

    /// 台帳のとおりの場所に実体がある Host のファイルの実パス。無い・別の置き場のもの・差し替わったものは
    /// `None`。agent へ渡すパスと見せるフォルダは、必ずここを通す。
    pub(crate) async fn usable(
        &self,
        sessions: &SessionRepository,
        record: &FileRecord,
    ) -> Option<String> {
        if record.machine != HOST_MACHINE || record.state != FileState::Ready {
            return None;
        }
        let size = u64::try_from(record.size).ok()?;
        let root = self.root(sessions).await.ok()?;
        if record.inbox != root.id() {
            return None;
        }
        let path = root.published(&record.id, &record.name, size)?;
        let path = path.to_str()?;
        (record.path.as_deref() == Some(path)).then(|| path.to_owned())
    }

    /// 置き場の実パス。使えないときは `None`。
    pub(crate) async fn root_path(&self, sessions: &SessionRepository) -> Option<PathBuf> {
        Some(self.root(sessions).await.ok()?.path().to_owned())
    }

    /// テストで置き場の錠を握り、実体に触れる処理を待たせる。
    #[cfg(test)]
    pub(crate) async fn hold(&self) -> impl Drop + '_ {
        self.root.lock().await
    }

    fn upload(&self, owner: &str, id: &str) -> Option<Arc<Upload>> {
        self.uploads
            .lock()
            .unwrap()
            .get(id)
            .filter(|upload| upload.owner == owner)
            .cloned()
    }

    fn forget(&self, id: &str) {
        self.uploads.lock().unwrap().remove(id);
    }

    /// 同時数に空きがあれば、`upload` を処理中にする。
    fn take_slot(&self, id: &str, upload: &Arc<Upload>) -> Result<Running, UploadError> {
        let uploads = self.uploads.lock().unwrap();
        if !upload.is_active(self.limits.idle) {
            let active = uploads
                .iter()
                .filter(|(other, entry)| other.as_str() != id && entry.is_active(self.limits.idle))
                .count();
            if active >= self.limits.max_uploads {
                return Err(busy_uploads());
            }
        }
        Ok(Running::start(upload.clone()))
    }

    /// chunk の本文を読む前に取る枠。受け取り中でなければ `None` (`append` が理由を返す)。
    pub(crate) fn reserve(&self, owner: &str, id: &str) -> Result<Option<Running>, UploadError> {
        self.upload(owner, id)
            .map(|upload| self.take_slot(id, &upload))
            .transpose()
    }

    /// 前の実行で残った実体の大きさ。メモリ版は行が消えるので、合計の上限にはこれも数える。
    async fn leftover_bytes(
        &self,
        sessions: &SessionRepository,
        root: &Root,
    ) -> Result<u64, UploadError> {
        // 先に一覧を取ってから行を読む。逆だと、間に始まった受け取りを二重に数える。
        let ids: HashSet<String> = root.entries().into_iter().map(|(id, _)| id).collect();
        let known = sessions.file_ids().await?;
        Ok(ids
            .iter()
            .filter(|id| !known.contains(*id))
            .map(|id| root.size_of(id))
            .sum())
    }

    fn check_size(&self, size: u64) -> Result<(), UploadError> {
        if size > self.limits.max_file_bytes {
            return Err(failed(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "This file is larger than the limit of {} bytes per file.",
                    self.limits.max_file_bytes
                ),
            ));
        }
        Ok(())
    }

    /// 受け取りを始める。`name` は正規化して使う。
    pub(crate) async fn begin(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        name: &str,
        size: u64,
        (machine, identity): (&str, &str),
    ) -> Result<Started, UploadError> {
        self.check_size(size)?;
        let root = self.root(sessions).await?;
        let mut max_total = self.limits.max_total_bytes;
        if !sessions.is_persistent() {
            max_total = max_total.saturating_sub(self.leftover_bytes(sessions, &root).await?);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let name = kotoyose_domain::safe_file_name(name);
        let upload = Arc::new(Upload {
            owner: owner.to_owned(),
            inbox: root.id().to_owned(),
            name: name.clone(),
            size,
            activity: Mutex::new((Instant::now(), 0)),
            progress: Arc::new(tokio::sync::Mutex::new(Progress {
                received: 0,
                hasher: Sha256::new(),
                done: false,
            })),
        });
        // 行を作る前に一覧へ載せる。掃除が受け取り中のものを消さないようにするため。
        let _running = {
            let mut uploads = self.uploads.lock().unwrap();
            let active = uploads
                .values()
                .filter(|entry| entry.is_active(self.limits.idle))
                .count();
            if active >= self.limits.max_uploads {
                return Err(busy_uploads());
            }
            uploads.insert(id.clone(), upload.clone());
            Running::start(upload)
        };
        let now = Utc::now();
        let row = FileRecord {
            id: id.clone(),
            owner: owner.to_owned(),
            name: name.clone(),
            size: i64::try_from(size).unwrap_or(i64::MAX),
            sha256: None,
            state: FileState::Receiving,
            machine: machine.into(),
            identity: identity.into(),
            direct: false,
            inbox: root.id().to_owned(),
            path: None,
            created_at: now,
            last_used_at: now,
        };
        match sessions.insert_file(&row, max_total).await {
            Ok(true) => {}
            Ok(false) => {
                self.forget(&id);
                return Err(failed(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "There is not enough room for this file. Delete conversations with attachments, or wait for older files to expire.",
                ));
            }
            Err(error) => {
                self.forget(&id);
                return Err(error.into());
            }
        }
        if let Err(error) = root.create_part(&id) {
            self.discard(sessions, owner, &id, root.id()).await;
            return Err(write_failed(&error));
        }
        Ok(Started { id, name })
    }

    /// `offset` から追記して、受け取った合計を返す。`slot` は `reserve` の結果。呼び出しが打ち切られないように
    /// 実行すること。
    pub(crate) async fn append(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        id: &str,
        slot: Option<Running>,
        offset: u64,
        bytes: bytes::Bytes,
    ) -> Result<u64, UploadError> {
        let Some(running) = slot else {
            return Err(self.missing_upload(sessions, owner, id).await?);
        };
        let upload = running.0.clone();
        let mut progress = upload.progress.clone().lock_owned().await;
        if progress.done {
            return Err(gone());
        }
        if offset != progress.received {
            return Err(UploadError::Position {
                detail: "The upload position does not match.",
                received: progress.received,
            });
        }
        let end = offset.saturating_add(bytes.len() as u64);
        if end > upload.size {
            return Err(failed(
                StatusCode::PAYLOAD_TOO_LARGE,
                "This chunk goes past the declared file size.",
            ));
        }
        let root = self.root(sessions).await?;
        if root.id() != upload.inbox {
            return Err(gone());
        }
        let target = id.to_owned();
        let written = tokio::task::spawn_blocking(move || {
            let result = root.write_at(&target, offset, &bytes);
            if result.is_ok() {
                progress.hasher.update(&bytes);
                progress.received = end;
            } else {
                progress.done = true;
            }
            result
        })
        .await
        .map_err(|_| failed(StatusCode::INTERNAL_SERVER_ERROR, "file task failed"))?;
        if let Err(error) = written {
            self.discard(sessions, owner, id, &upload.inbox).await;
            return Err(write_failed(&error));
        }
        Ok(end)
    }

    /// 一覧に無い受け取りへの要求に返すもの。完了済みなら現在の位置を、それ以外は「もう無い」を返す。
    async fn missing_upload(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        id: &str,
    ) -> Result<UploadError, UploadError> {
        Ok(match self.row(sessions, owner, id).await? {
            Some(row) if row.direct => failed(
                StatusCode::CONFLICT,
                "This file is passed to the Child directly and takes no content here.",
            ),
            Some(row) if row.state != FileState::Receiving => UploadError::Position {
                detail: "This upload is already complete.",
                received: u64::try_from(row.size).unwrap_or(0),
            },
            _ => gone(),
        })
    }

    async fn row(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        id: &str,
    ) -> Result<Option<FileRecord>, UploadError> {
        if !disk::is_file_id(id) {
            return Ok(None);
        }
        let root = self.root(sessions).await?;
        Ok(sessions
            .get_file(owner, id)
            .await?
            .filter(|row| row.inbox == root.id()))
    }

    /// 全部受け取ったものを置き場に出し、sha256 と状態を返す。完了済みなら同じ結果を返す。最後の値は、この
    /// 呼び出しが完了させたか (Child への送り出しは、そのときだけ始める)。
    pub(crate) async fn complete(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        id: &str,
    ) -> Result<(String, FileState, bool), UploadError> {
        let done = |(sha256, state)| (sha256, state, false);
        let Some(upload) = self.upload(owner, id) else {
            return self.completed(sessions, owner, id).await.map(done);
        };
        let mut progress = upload.progress.clone().lock_owned().await;
        if progress.done {
            return self.completed(sessions, owner, id).await.map(done);
        }
        if progress.received != upload.size {
            return Err(UploadError::Position {
                detail: "The upload is not finished.",
                received: progress.received,
            });
        }
        // 書き込みは済んでいるので、同時数の空きは待たない。受け取りが揃う前に処理中にはしない
        // (未完の complete で、chunk の空きの確認を飛ばせないように)。
        let _running = Running::start(upload.clone());
        let root = self.root(sessions).await?;
        if root.id() != upload.inbox {
            return Err(gone());
        }
        let (target, name) = (id.to_owned(), upload.name.clone());
        let published = tokio::task::spawn_blocking(move || root.publish(&target, &name))
            .await
            .map_err(|_| failed(StatusCode::INTERNAL_SERVER_ERROR, "file task failed"))?;
        progress.done = true;
        let path = match published {
            Ok(path) => path,
            Err(error) => {
                self.discard(sessions, owner, id, &upload.inbox).await;
                return Err(write_failed(&error));
            }
        };
        let Some(path) = path.to_str() else {
            self.discard(sessions, owner, id, &upload.inbox).await;
            return Err(failed(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the upload folder path is not UTF-8",
            ));
        };
        let sha256 = hex::encode(progress.hasher.clone().finalize());
        // Child 宛ては `delivering` になる。呼び出し側が送り出しを始める。
        match sessions.complete_file(id, &sha256, path, Utc::now()).await {
            Ok(true) => {}
            Ok(false) => {
                self.discard(sessions, owner, id, &upload.inbox).await;
                return Err(gone());
            }
            Err(error) => {
                self.discard(sessions, owner, id, &upload.inbox).await;
                return Err(error.into());
            }
        }
        self.forget(id);
        let (sha256, state) = self.completed(sessions, owner, id).await?;
        Ok((sha256, state, true))
    }

    async fn completed(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        id: &str,
    ) -> Result<(String, FileState), UploadError> {
        match self.row(sessions, owner, id).await? {
            Some(FileRecord {
                sha256: Some(sha256),
                state,
                ..
            }) => Ok((sha256, state)),
            _ => Err(gone()),
        }
    }

    /// 行と、受け取った位置。
    pub(crate) async fn status(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        id: &str,
    ) -> Result<(FileRecord, u64), UploadError> {
        let upload = self.upload(owner, id);
        let received = match &upload {
            Some(upload) => Some(upload.progress.lock().await.received),
            None => None,
        };
        let row = self.row(sessions, owner, id).await?.ok_or_else(not_found)?;
        let received = match (row.state, received) {
            (FileState::Receiving, Some(received)) => received,
            // 直接渡しは Host が何も受け取らない。
            (FileState::Receiving, None) if row.direct => 0,
            // 途中経過を失った受け取りは、続けられない。
            (FileState::Receiving, None) => return Err(gone()),
            _ => u64::try_from(row.size).unwrap_or(0),
        };
        Ok((row, received))
    }

    /// 会話に結び付いていないファイルを取り消す。
    pub(crate) async fn delete(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        id: &str,
    ) -> Result<(), UploadError> {
        if !disk::is_file_id(id) {
            return Err(not_found());
        }
        let root = self.root(sessions).await?;
        let upload = self.upload(owner, id);
        // 書き込み中の chunk が終わるのを待ってから消す。
        let mut progress = match &upload {
            Some(upload) => Some(upload.progress.lock().await),
            None => None,
        };
        match sessions.delete_file(owner, id, root.id()).await? {
            DeleteFile::Deleted(row) => {
                if let Some(progress) = progress.as_mut() {
                    progress.done = true;
                }
                self.forget(id);
                self.remove(sessions, &[row]).await;
                Ok(())
            }
            DeleteFile::Linked => Err(failed(
                StatusCode::CONFLICT,
                "This file is part of a conversation. It is removed with the conversation or when it expires.",
            )),
            DeleteFile::NotFound => Err(not_found()),
        }
    }

    /// 失敗した受け取りの行と実体を消す。
    async fn discard(&self, sessions: &SessionRepository, owner: &str, id: &str, inbox: &str) {
        self.forget(id);
        match sessions.delete_file(owner, id, inbox).await {
            Ok(DeleteFile::Deleted(row)) => self.remove(sessions, &[row]).await,
            Ok(_) => {}
            // 行が残っても、期限か次の起動の掃除で消える。
            Err(error) => tracing::warn!(%error, "removing a failed upload's row failed"),
        }
    }

    /// 行を消したファイルのうち、自分の置き場の実体を消す。消せなかったものと別の置き場のものは、
    /// 持ち主の掃除で消える。
    pub(crate) async fn remove(&self, sessions: &SessionRepository, rows: &[FileRecord]) {
        if rows.is_empty() {
            return;
        }
        let Ok(root) = self.root(sessions).await else {
            return;
        };
        self.remove_rows(&root, rows).await;
    }

    /// 消した行の実体を、Host と Child の両方から片付ける。自分の置き場の行だけ。
    async fn remove_rows(&self, root: &Arc<Root>, rows: &[FileRecord]) {
        let own: Vec<FileRecord> = rows
            .iter()
            .filter(|row| row.inbox == root.id())
            .cloned()
            .collect();
        {
            let mut directs = self.directs.lock().unwrap();
            for row in &own {
                directs.remove(&row.id);
            }
        }
        self.deliveries.discard(&own);
        remove_from(root, &own).await;
    }

    /// Child へ送る Host の実体。台帳のとおりの大きさで置かれていなければ `None`。
    async fn host_copy(
        &self,
        sessions: &SessionRepository,
        id: &str,
        name: &str,
        size: u64,
    ) -> Option<PathBuf> {
        self.root(sessions).await.ok()?.published(id, name, size)
    }

    /// Child が受け取った後の Host の実体を消す。失敗は次の掃除が拾う。
    async fn drop_host_copy(&self, sessions: &SessionRepository, id: &str) {
        let Ok(root) = self.root(sessions).await else {
            return;
        };
        let id = id.to_owned();
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(error) = root.remove(&id) {
                tracing::warn!(%error, id, "removing a delivered file failed; will retry later");
            }
        })
        .await;
    }

    /// 期限切れと、行の無い実体を消す。置き場を持てない Host は、行も消さない (持っている側が消す)。
    pub async fn sweep(&self, sessions: &SessionRepository) {
        let Ok(root) = self.root(sessions).await else {
            return;
        };
        self.sweep_root(sessions, &root).await;
    }

    async fn sweep_root(&self, sessions: &SessionRepository, root: &Arc<Root>) {
        let now = Utc::now();
        let mut receiving: Vec<String> = {
            let mut uploads = self.uploads.lock().unwrap();
            uploads.retain(|_, upload| upload.idle_for() < self.limits.unlinked);
            uploads.keys().cloned().collect()
        };
        {
            let mut directs = self.directs.lock().unwrap();
            directs.retain(|_, created| created.elapsed() < self.limits.unlinked);
            receiving.extend(directs.keys().cloned());
        }
        receiving.extend(self.deliveries.active());
        match sessions
            .expire_files(
                root.id(),
                before(now, self.limits.retention),
                before(now, self.limits.unlinked),
                &receiving,
            )
            .await
        {
            Ok(rows) => self.remove_rows(root, &rows).await,
            Err(error) => tracing::warn!(%error, "expiring files failed"),
        }
        self.sweep_orphans(sessions, root).await;
    }

    /// 行の無い実体を消す。
    async fn sweep_orphans(&self, sessions: &SessionRepository, root: &Root) {
        // 先に一覧を取ってから行を読む。逆だと、間に始まった受け取りを消す。
        let entries = root.entries();
        let known = match sessions.file_ids().await {
            Ok(known) => known,
            Err(error) => {
                tracing::warn!(%error, "listing files failed");
                return;
            }
        };
        // Child に届いた行の Host の実体は要らない (受け取り直後に消し損ねた分)。
        let delivered = match sessions.delivered_file_ids(root.id()).await {
            Ok(delivered) => delivered,
            Err(error) => {
                tracing::warn!(%error, "listing delivered files failed");
                return;
            }
        };
        // メモリ版は再起動で行がすべて消える。同じ置き場を使っていた別の保存先の分を消さないよう、古いものだけにする。
        let keep_newer_than = (!sessions.is_persistent())
            .then(|| SystemTime::now().checked_sub(self.limits.retention))
            .flatten();
        for (id, modified) in entries {
            if !delivered.contains(&id)
                && (known.contains(&id) || keep_newer_than.is_some_and(|limit| modified > limit))
            {
                continue;
            }
            if let Err(error) = root.remove(&id) {
                tracing::warn!(%error, id, "removing a leftover file failed");
            }
        }
    }

    /// 起動時に置き場を開き、後片付け (前の実行の受け取り中と、行の無い実体) をする。要求を受け付ける前に呼ぶ。
    /// 開けなければ、初めて開けた時に行う。
    pub async fn recover(&self, sessions: &SessionRepository) {
        if self.root(sessions).await.is_err() {
            tracing::warn!(
                path = %self.dir.display(),
                "the upload folder is not available; it is cleaned up when it first opens"
            );
        }
    }

    /// 定期的に掃除する。
    pub fn spawn_sweeper(self: &Arc<Self>, sessions: Arc<SessionRepository>) {
        let inbox = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(SWEEP_INTERVAL);
            // 最初の tick はすぐ返る。起動時の分は `recover` が済ませている。
            tick.tick().await;
            loop {
                tick.tick().await;
                let Some(inbox) = inbox.upgrade() else {
                    break;
                };
                inbox.sweep(&sessions).await;
            }
        });
    }
}

/// `rows` のうち `root` の置き場のものの実体を消す。
async fn remove_from(root: &Arc<Root>, rows: &[FileRecord]) {
    let ids: Vec<String> = rows
        .iter()
        .filter(|row| row.inbox == root.id())
        .map(|row| row.id.clone())
        .collect();
    let root = root.clone();
    let _ = tokio::task::spawn_blocking(move || {
        for id in ids {
            if let Err(error) = root.remove(&id) {
                tracing::warn!(%error, id, "removing a file failed; will retry later");
            }
        }
    })
    .await;
}

fn before(now: DateTime<Utc>, age: Duration) -> DateTime<Utc> {
    TimeDelta::from_std(age)
        .ok()
        .and_then(|age| now.checked_sub_signed(age))
        .unwrap_or(DateTime::UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_disk_is_reported_as_507() {
        for (kind, status) in [
            (io::ErrorKind::StorageFull, 507),
            (io::ErrorKind::QuotaExceeded, 507),
            (io::ErrorKind::PermissionDenied, 500),
        ] {
            let UploadError::App(error) = write_failed(&kind.into()) else {
                panic!("an app error");
            };
            assert_eq!(error.status.as_u16(), status, "{kind:?}");
        }
    }
}
