//! 添付ファイルの受け取り (分割 upload) と、Host の置き場の後片付け。
//!
//! 台帳は `SessionRepository` の `files`、実体は `disk` の置き場にある。受け取り中の状態 (どこまで書いたか、
//! sha256 の途中) はメモリだけに持つので、再開できるのは Host が動いている間だけ。
//!
//! 順序の約束: 行を作ってから実体を作り、行を消してから実体を消す。これで「行の無い実体」は常にごみになる。

mod disk;

use crate::error::AppError;
use axum::http::StatusCode;
use chrono::{DateTime, TimeDelta, Utc};
use disk::{Root, RootError};
use kotoyose_storage::{DeleteFile, FileRecord, FileState, HOST_MACHINE, SessionRepository};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io,
    path::PathBuf,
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

/// `KOTOYOSE_INBOX_DIR` を優先し、既定は状態フォルダの下の `inbox`。
fn default_dir() -> PathBuf {
    std::env::var_os("KOTOYOSE_INBOX_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join(".local/share/kotoyose/inbox")
        })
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

/// 要求を処理している間の印。
struct Running(Arc<Upload>);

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

/// Host の受け取りフォルダと、受け取り中の一覧。
pub struct FileInbox {
    dir: PathBuf,
    pub(crate) limits: FileLimits,
    root: Mutex<Option<Arc<Root>>>,
    uploads: Mutex<HashMap<String, Arc<Upload>>>,
}

/// 作った受け取り。
pub(crate) struct Started {
    pub id: String,
    pub name: String,
}

impl FileInbox {
    /// 作るだけではフォルダに触れない (最初の利用か `start` で開く)。
    pub fn new(dir: PathBuf, limits: FileLimits) -> Self {
        Self {
            dir,
            limits,
            root: Mutex::default(),
            uploads: Mutex::default(),
        }
    }

    pub fn from_env() -> Self {
        Self::new(default_dir(), FileLimits::from_env())
    }

    fn root(&self) -> Result<Arc<Root>, UploadError> {
        let mut slot = self.root.lock().unwrap();
        if let Some(root) = slot.as_ref().filter(|root| root.is_intact()) {
            return Ok(root.clone());
        }
        // 開き直す前に、持っているロックを放す。
        *slot = None;
        match Root::open(&self.dir) {
            Ok(root) => Ok(slot.insert(Arc::new(root)).clone()),
            Err(RootError::Busy) => Err(failed(
                StatusCode::SERVICE_UNAVAILABLE,
                "Another Kotoyose Host is using the upload folder. Set KOTOYOSE_INBOX_DIR to a different folder.",
            )),
            Err(RootError::Unusable(reason)) => {
                tracing::warn!(path = %self.dir.display(), %reason, "the upload folder cannot be used");
                Err(failed(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "The upload folder cannot be used. Check the Host log.",
                ))
            }
        }
    }

    /// 台帳のとおりの場所に実体がある Host のファイルの実パス。無い・置き場が変わった・差し替わったものは
    /// `None`。agent へ渡すパスと見せるフォルダは、必ずここを通す。
    pub(crate) fn usable(&self, record: &FileRecord) -> Option<String> {
        if record.machine != HOST_MACHINE || record.state != FileState::Ready {
            return None;
        }
        let size = u64::try_from(record.size).ok()?;
        let path = self
            .root()
            .ok()?
            .published(&record.id, &record.name, size)?;
        let path = path.to_str()?;
        (record.path.as_deref() == Some(path)).then(|| path.to_owned())
    }

    /// 置き場の実パス。使えないときは `None`。
    pub(crate) fn root_path(&self) -> Option<PathBuf> {
        Some(self.root().ok()?.path().to_owned())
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

    /// 受け取りを始める。`name` は正規化して使う。
    pub(crate) async fn begin(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        name: &str,
        size: u64,
    ) -> Result<Started, UploadError> {
        if size > self.limits.max_file_bytes {
            return Err(failed(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "This file is larger than the limit of {} bytes per file.",
                    self.limits.max_file_bytes
                ),
            ));
        }
        let root = self.root()?;
        let id = uuid::Uuid::new_v4().to_string();
        let name = kotoyose_domain::safe_file_name(name);
        let upload = Arc::new(Upload {
            owner: owner.to_owned(),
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
            machine: HOST_MACHINE.into(),
            path: None,
            created_at: now,
            last_used_at: now,
        };
        match sessions
            .insert_file(&row, self.limits.max_total_bytes)
            .await
        {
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
            self.discard(sessions, owner, &id).await;
            return Err(write_failed(&error));
        }
        Ok(Started { id, name })
    }

    /// `offset` から追記して、受け取った合計を返す。呼び出しが打ち切られないように実行すること。
    pub(crate) async fn append(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        id: &str,
        offset: u64,
        bytes: bytes::Bytes,
    ) -> Result<u64, UploadError> {
        let Some(upload) = self.upload(owner, id) else {
            return Err(self.missing_upload(sessions, owner, id).await?);
        };
        let _running = self.take_slot(id, &upload)?;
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
        let root = self.root()?;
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
            self.discard(sessions, owner, id).await;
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
        Ok(sessions.get_file(owner, id).await?)
    }

    /// 全部受け取ったものを置き場に出し、sha256 を返す。完了済みなら同じ結果を返す。
    pub(crate) async fn complete(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        id: &str,
    ) -> Result<(String, FileState), UploadError> {
        let Some(upload) = self.upload(owner, id) else {
            return self.completed(sessions, owner, id).await;
        };
        // 書き込みは済んでいるので、同時数の空きは待たない。
        let _running = Running::start(upload.clone());
        let mut progress = upload.progress.clone().lock_owned().await;
        if progress.done {
            return self.completed(sessions, owner, id).await;
        }
        if progress.received != upload.size {
            return Err(UploadError::Position {
                detail: "The upload is not finished.",
                received: progress.received,
            });
        }
        let root = self.root()?;
        let (target, name) = (id.to_owned(), upload.name.clone());
        let published = tokio::task::spawn_blocking(move || root.publish(&target, &name))
            .await
            .map_err(|_| failed(StatusCode::INTERNAL_SERVER_ERROR, "file task failed"))?;
        progress.done = true;
        let path = match published {
            Ok(path) => path,
            Err(error) => {
                self.discard(sessions, owner, id).await;
                return Err(write_failed(&error));
            }
        };
        let Some(path) = path.to_str() else {
            self.discard(sessions, owner, id).await;
            return Err(failed(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the upload folder path is not UTF-8",
            ));
        };
        let sha256 = hex::encode(progress.hasher.clone().finalize());
        match sessions.complete_file(id, &sha256, path, Utc::now()).await {
            Ok(true) => {}
            Ok(false) => {
                self.discard(sessions, owner, id).await;
                return Err(gone());
            }
            Err(error) => {
                self.discard(sessions, owner, id).await;
                return Err(error.into());
            }
        }
        self.forget(id);
        Ok((sha256, FileState::Ready))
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
        let upload = self.upload(owner, id);
        // 書き込み中の chunk が終わるのを待ってから消す。
        let mut progress = match &upload {
            Some(upload) => Some(upload.progress.lock().await),
            None => None,
        };
        match sessions.delete_file(owner, id).await? {
            DeleteFile::Deleted(row) => {
                if let Some(progress) = progress.as_mut() {
                    progress.done = true;
                }
                self.forget(id);
                self.remove(&[row]).await;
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
    async fn discard(&self, sessions: &SessionRepository, owner: &str, id: &str) {
        self.forget(id);
        match sessions.delete_file(owner, id).await {
            Ok(DeleteFile::Deleted(row)) => self.remove(&[row]).await,
            Ok(_) => {}
            // 行が残っても、期限か次の起動の掃除で消える。
            Err(error) => tracing::warn!(%error, "removing a failed upload's row failed"),
        }
    }

    /// 行を消したファイルの実体を消す。消せなかったものは、次の掃除で消す。
    pub(crate) async fn remove(&self, rows: &[FileRecord]) {
        if rows.is_empty() {
            return;
        }
        let Ok(root) = self.root() else {
            return;
        };
        let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        let _ = tokio::task::spawn_blocking(move || {
            for id in ids {
                if let Err(error) = root.remove(&id) {
                    tracing::warn!(%error, id, "removing a file failed; will retry later");
                }
            }
        })
        .await;
    }

    /// 期限切れと、行の無い実体を消す。
    pub async fn sweep(&self, sessions: &SessionRepository) {
        // 置き場を持てない Host は、行も消さない (持っている側が消す)。
        let Ok(root) = self.root() else {
            return;
        };
        let now = Utc::now();
        let receiving: Vec<String> = {
            let mut uploads = self.uploads.lock().unwrap();
            uploads.retain(|_, upload| upload.idle_for() < self.limits.unlinked);
            uploads.keys().cloned().collect()
        };
        match sessions
            .expire_files(
                before(now, self.limits.retention),
                before(now, self.limits.unlinked),
                &receiving,
            )
            .await
        {
            Ok(rows) => self.remove(&rows).await,
            Err(error) => tracing::warn!(%error, "expiring files failed"),
        }
        self.sweep_orphans(sessions, root).await;
    }

    /// 行の無い実体を消す。
    async fn sweep_orphans(&self, sessions: &SessionRepository, root: Arc<Root>) {
        // 先に一覧を取ってから行を読む。逆だと、間に始まった受け取りを消す。
        let entries = root.entries();
        let known = match sessions.file_ids().await {
            Ok(known) => known,
            Err(error) => {
                tracing::warn!(%error, "listing files failed");
                return;
            }
        };
        // メモリ版は再起動で行がすべて消える。同じ置き場を使っていた別の保存先の分を消さないよう、古いものだけにする。
        let keep_newer_than = (!sessions.is_persistent())
            .then(|| SystemTime::now().checked_sub(self.limits.retention))
            .flatten();
        for (id, modified) in entries {
            if known.contains(&id) || keep_newer_than.is_some_and(|limit| modified > limit) {
                continue;
            }
            if let Err(error) = root.remove(&id) {
                tracing::warn!(%error, id, "removing a leftover file failed");
            }
        }
    }

    /// 起動時の後片付け (前の実行の受け取り中と、行の無い実体)。要求を受け付ける前に呼ぶ。
    pub async fn recover(&self, sessions: &SessionRepository) {
        if self.root().is_err() {
            return;
        }
        match sessions.remove_receiving_files().await {
            Ok(rows) => self.remove(&rows).await,
            Err(error) => tracing::warn!(%error, "removing unfinished uploads failed"),
        }
        self.sweep(sessions).await;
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
