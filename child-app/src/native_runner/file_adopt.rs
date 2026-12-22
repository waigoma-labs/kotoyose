//! デスクトップアプリからの直接渡し (`file_expect` / `file_adopt`)。守ることは protocol の `file_adopt` にある。
//!
//! `<id>.expect/` は、同じ利用者の別のプログラムも書ける場所。中のファイルは名前を変えて出さず、開いた handle から
//! Child が作る `.part` へ書き写しながら照合する。出すのは照合したバイトそのものなので、元の書き手が handle を
//! 持ち続けていても、出した後の中身は変わらない。
//!
//! 予約は [`super::State::expects`] に持つ。返すのは、表から外すときの 1 回だけ (adopt の終わり・`file_remove`・
//! 取り消し・期限)。予約はプロセス内だけなので、再起動の後の `file_adopt` は断り、受け口は掃除が消す。

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::SystemTime,
};

use anyhow::{Context, Result};
use kotoyose_domain::safe_file_name;
use kotoyose_protocol::{
    file_adopt::{self as wire, AdoptRequest, AdoptResult, ExpectRequest, ExpectResult},
    file_transfer::{Failure, FailureReason},
};
use kotoyose_runtime::secure_files::is_link;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::sync::mpsc;

use super::{
    FileStore, Transfer, cancelled_failure, check_id, emit, error_frame, failure, invalid,
    new_part, private_dir, remove_entry, remove_until_gone, storage,
};
use crate::{frame::Frame, runner::Event, state::Policy};

/// 1 回に書き写す大きさ。取り消しはこの区切りで見る。
const COPY_BYTES: usize = 1024 * 1024;

/// 受け口 1 つぶんの予約。
pub(super) struct Expected {
    name: String,
    pub(super) size: u64,
    /// 今この予約を扱っている要求の取り消しの印。
    token: Arc<AtomicBool>,
    /// 書き写しの間だけ持たれる。`file_remove` はこれで終わりを待つ。
    working: Arc<Mutex<()>>,
    adopting: bool,
    /// 受け口が最後に変わったのを見た時刻。
    changed: SystemTime,
    seen: Seen,
}

#[cfg(test)]
impl Expected {
    pub(super) fn is_adopting(&self) -> bool {
        self.adopting
    }
}

/// 受け口の見た目。変われば、複写が続いている。
#[derive(Clone, Copy, PartialEq, Eq)]
struct Seen {
    len: u64,
    modified: Option<SystemTime>,
}

fn folder_of(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}{}", wire::EXPECT_SUFFIX))
}

/// link は辿らない。Windows の複写は終わりに元の更新時刻を写すことがあるので、大きさも見る。
fn observe(folder: &Path) -> Seen {
    let meta = |path: &Path| fs::symlink_metadata(path).ok();
    let incoming = meta(&folder.join(wire::INCOMING));
    Seen {
        len: incoming.as_ref().map_or(0, fs::Metadata::len),
        modified: [meta(folder), incoming]
            .into_iter()
            .flatten()
            .filter_map(|meta| meta.modified().ok())
            .max(),
    }
}

/// `<id>.expect` を消す。link はそれ自体を消し、無ければ成功。
fn remove_folder(root: &Path, id: &str) -> io::Result<()> {
    let folder = folder_of(root, id);
    match fs::symlink_metadata(&folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => remove_until_gone(&folder, remove_entry),
    }
}

impl FileStore {
    /// 受け口を消す。消せなければ覚えておき、見張りの task ([`Self::reap_waiting`]) が消し直す。
    pub(super) fn discard_folder(&self, root: &Path, id: &str) -> io::Result<()> {
        let removed = remove_folder(root, id);
        let mut state = self.lock();
        match &removed {
            Ok(()) => {
                state.leftovers.remove(id);
            }
            // 消し直すたびには書かない。
            Err(error) => {
                if state.leftovers.insert(id.to_owned()) {
                    tracing::warn!(
                        "a folder for a direct file was not deleted: {}",
                        error.kind()
                    );
                }
            }
        }
        removed
    }

    fn expect_file(
        &self,
        request: &ExpectRequest,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<ExpectResult, Failure> {
        check_id(&request.id)?;
        if safe_file_name(&request.name) != request.name {
            return Err(invalid("The file name is not allowed."));
        }
        if request.size > self.limits.max_file {
            return Err(failure(
                FailureReason::TooLarge,
                "The file is larger than this computer accepts.",
            ));
        }
        let id = request.id.as_str();
        let _disk = self.lock_disk();
        let root = self.root(true)?.expect("created root");
        let taken = {
            let state = self.lock();
            state.slots.contains_key(id) || state.expects.contains_key(id)
        };
        let folder = folder_of(&root, id);
        if taken
            || fs::symlink_metadata(root.join(id)).is_ok()
            || fs::symlink_metadata(&folder).is_ok()
        {
            return Err(failure(
                FailureReason::Exists,
                "This file is already here or waiting to be received.",
            ));
        }
        self.admit(&root, request.size)?;
        private_dir().create(&folder).map_err(storage)?;
        let seen = observe(&folder);
        let mut state = self.lock();
        if cancelled.load(Ordering::SeqCst) {
            drop(state);
            let _ = self.discard_folder(&root, id);
            return Err(cancelled_failure());
        }
        state.expects.insert(
            id.to_owned(),
            Expected {
                name: request.name.clone(),
                size: request.size,
                token: cancelled.clone(),
                working: Arc::default(),
                adopting: false,
                changed: SystemTime::now(),
                seen,
            },
        );
        Ok(ExpectResult { id: id.to_owned() })
    }

    /// 受け口のファイルを `<id>/<name>` に出す。結果によらず、受け口と予約はここで終わる。
    fn adopt_file(
        &self,
        request: &AdoptRequest,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<AdoptResult, Failure> {
        let id = request.id.as_str();
        check_id(id)?;
        let claimed = match self.lock().expects.get_mut(id) {
            Some(expected) if expected.adopting => {
                return Err(failure(
                    FailureReason::Busy,
                    "This file is already being received.",
                ));
            }
            Some(expected) => {
                expected.adopting = true;
                expected.token = cancelled.clone();
                let agrees = expected.name == request.name && expected.size == request.size;
                Some((expected.working.clone(), agrees))
            }
            None => None,
        };
        // 台帳を放してから調べる。
        let Some((working, agrees)) = claimed else {
            return Err(self.not_expected(id));
        };
        let outcome = {
            let _working = working.lock().expect("direct file");
            if !agrees {
                Err(invalid("The file does not match what was expected."))
            } else {
                self.copy_in(request, cancelled)
            }
        };
        self.end_expect(id, cancelled);
        outcome.map(|path| AdoptResult {
            id: id.to_owned(),
            path,
        })
    }

    fn not_expected(&self, id: &str) -> Failure {
        let received = self
            .root
            .as_ref()
            .is_some_and(|root| fs::symlink_metadata(root.join(id)).is_ok());
        if received {
            failure(FailureReason::Exists, "This file was already received.")
        } else {
            failure(
                FailureReason::Storage,
                "This computer is not waiting for this file.",
            )
        }
    }

    fn copy_in(
        &self,
        request: &AdoptRequest,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<String, Failure> {
        let id = request.id.as_str();
        if request.sha256.len() != 64
            || !request
                .sha256
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(invalid("The SHA-256 of the file is not valid."));
        }
        let gone = || {
            failure(
                FailureReason::Storage,
                "The folder for this file is gone from this computer.",
            )
        };
        let root = self.root(false)?.ok_or_else(gone)?;
        let folder = folder_of(&root, id);
        let meta = fs::symlink_metadata(&folder).map_err(|_| gone())?;
        if !meta.is_dir() || is_link(&meta) {
            return Err(gone());
        }
        let mut source = open_incoming(&folder.join(wire::INCOMING), request.size)?;
        let stamp = |file: &File| {
            file.metadata()
                .map(|meta| (meta.len(), meta.modified().ok()))
                .map_err(storage)
        };
        let before = stamp(&source)?;
        // `.part` を調べて作るのは `disk` を持つ間だけ。書き写しの間は持たない。
        let part = {
            let _disk = self.lock_disk();
            new_part(&root, id)?
        };
        let mut transfer = Transfer {
            part,
            name: request.name.clone(),
            sha256: request.sha256.clone(),
            size: request.size,
            received: 0,
            hash: ring::digest::Context::new(&ring::digest::SHA256),
        };
        let wrong_size = || {
            failure(
                FailureReason::SizeMismatch,
                "The copied file is not the expected size.",
            )
        };
        let mut buffer = vec![0; COPY_BYTES];
        loop {
            if cancelled.load(Ordering::SeqCst) {
                return Err(cancelled_failure());
            }
            let read = match source.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(storage(error)),
            };
            transfer.received += read as u64;
            if transfer.received > transfer.size {
                return Err(wrong_size());
            }
            transfer
                .part
                .file
                .write_all(&buffer[..read])
                .map_err(storage)?;
            transfer.hash.update(&buffer[..read]);
        }
        if transfer.received != transfer.size {
            return Err(wrong_size());
        }
        if stamp(&source)? != before {
            return Err(still_copying());
        }
        drop(source);
        self.complete(id, transfer, cancelled)
    }

    /// `token` の要求が持っている予約を返し、受け口を消す。別の要求に移った予約には触れない。
    fn end_expect(&self, id: &str, token: &Arc<AtomicBool>) {
        let _disk = self.lock_disk();
        let released = {
            let mut state = self.lock();
            let mine = state
                .expects
                .get(id)
                .is_some_and(|expected| Arc::ptr_eq(&expected.token, token));
            mine && state.expects.remove(id).is_some()
        };
        if released && let Ok(Some(root)) = self.root(false) {
            let _ = self.discard_folder(&root, id);
        }
    }

    /// `file_remove` 用。予約を返し、書き写しが動いていれば止めて、終わるまで待つ。`disk` を持たずに呼ぶ。
    pub(super) fn stop_expect(&self, id: &str) {
        let Some(expected) = self.lock().expects.remove(id) else {
            return;
        };
        if expected.adopting {
            expected.token.store(true, Ordering::SeqCst);
        }
        // 印を見た書き写しが手放すまで。予約を持ったままの panic は、消すのを妨げない。
        drop(expected.working.lock());
    }

    /// 期限の切れた受け口と予約を消す。`disk` を持って呼ぶ。
    pub(super) fn reap_expects(&self, root: &Path, now: SystemTime) {
        let waiting: Vec<String> = {
            let state = self.lock();
            state
                .expects
                .iter()
                .filter(|(_, expected)| !expected.adopting)
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in waiting {
            let seen = observe(&folder_of(root, &id));
            let expired = {
                let mut state = self.lock();
                let Some(expected) = state.expects.get_mut(&id).filter(|e| !e.adopting) else {
                    continue;
                };
                if expected.seen != seen {
                    expected.seen = seen;
                    expected.changed = now;
                }
                let newest = seen
                    .modified
                    .map_or(expected.changed, |modified| modified.max(expected.changed));
                let expired = now
                    .duration_since(newest)
                    .is_ok_and(|age| age >= self.limits.expect_idle);
                if expired {
                    state.expects.remove(&id);
                }
                expired
            };
            if expired {
                let _ = self.discard_folder(root, &id);
            }
        }
    }

    /// 接続が無くても回る、予約の期限の確認と、消せなかった受け口の消し直し。
    pub(super) fn reap_waiting(&self) {
        {
            let state = self.lock();
            if state.expects.is_empty() && state.leftovers.is_empty() {
                return;
            }
        }
        let _disk = self.lock_disk();
        let root = match self.root(false) {
            Ok(Some(root)) => root,
            Ok(None) => {
                // 置き場ごと無くなった。消し直すものは無い。
                self.lock().leftovers.clear();
                return;
            }
            Err(_) => return,
        };
        // 受け口がある id は新しく予約できないので、残りは前のもの。
        let leftovers: Vec<String> = self.lock().leftovers.iter().cloned().collect();
        for id in leftovers {
            let _ = self.discard_folder(&root, &id);
        }
        self.reap_expects(&root, SystemTime::now());
    }

    /// 予約の無い受け口 (前の起動の残り) を期限で消す。残せば true。`disk` を持って呼ぶ。
    pub(super) fn sweep_expect(&self, root: &Path, id: &str, now: SystemTime) -> bool {
        if self.lock().expects.contains_key(id) {
            return false;
        }
        let expired = observe(&folder_of(root, id))
            .modified
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= self.limits.expect_idle);
        if expired {
            return self.discard_folder(root, id).is_err();
        }
        !expired
    }
}

fn still_copying() -> Failure {
    failure(FailureReason::Busy, "The file is still being copied.")
}

/// 受け口のファイルを、link を辿らず、FIFO などで止まらずに開く。通常のファイルで、大きさが合うものだけ。
fn open_incoming(path: &Path, size: u64) -> Result<File, Failure> {
    let unusable = || {
        failure(
            FailureReason::Storage,
            "The copied file is missing or cannot be used.",
        )
    };
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT。共有は読み取りと削除だけにして、書き手が残っていれば開けないようにする。
        options.custom_flags(0x0020_0000).share_mode(0x1 | 0x4);
    }
    let file = options.open(path).map_err(|error| {
        // ERROR_SHARING_VIOLATION
        if cfg!(windows) && error.raw_os_error() == Some(32) {
            still_copying()
        } else {
            unusable()
        }
    })?;
    let meta = file.metadata().map_err(storage)?;
    if !meta.is_file() || is_link(&meta) || has_other_names(&file) {
        return Err(unusable());
    }
    if meta.len() != size {
        return Err(failure(
            FailureReason::SizeMismatch,
            "The copied file is not the expected size.",
        ));
    }
    Ok(file)
}

/// hard link で、ほかの場所のファイルを指していないか。調べられなければ true。
#[cfg(unix)]
fn has_other_names(file: &File) -> bool {
    use std::os::unix::fs::MetadataExt;
    file.metadata().map_or(true, |meta| meta.nlink() != 1)
}

#[cfg(windows)]
fn has_other_names(file: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    // SAFETY: 全項目が整数の構造体で、0 は有効な値。
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: handle は開いている File のもので、info は書き込める領域。
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    ok == 0 || info.nNumberOfLinks != 1
}

#[cfg(not(any(unix, windows)))]
fn has_other_names(_: &File) -> bool {
    true
}

/// 応答の前に捨てられた (取り消し・runner の停止) ら、印を立てる。
struct CancelToken {
    cancelled: Arc<AtomicBool>,
    armed: bool,
}

impl Drop for CancelToken {
    fn drop(&mut self) {
        if self.armed {
            self.cancelled.store(true, Ordering::SeqCst);
        }
    }
}

/// 受け取りを許しているときだけ、要求を blocking pool で処理して応答する。
async fn answer<R, T>(
    sender: &mpsc::Sender<Event>,
    id: u32,
    store: Arc<FileStore>,
    allowed: bool,
    payload: Value,
    (result_kind, error_kind): (&'static str, &'static str),
    work: fn(&FileStore, &R, &Arc<AtomicBool>) -> Result<T, Failure>,
) -> Result<()>
where
    R: DeserializeOwned + Send + 'static,
    T: Serialize + Send + 'static,
{
    let target = payload["id"].as_str().unwrap_or_default().to_owned();
    let request = serde_json::from_value::<R>(payload);
    let outcome = if !allowed {
        // 許していたときに作った受け口は、残さない。
        let store = store.clone();
        tokio::task::spawn_blocking(move || {
            if check_id(&target).is_ok() {
                store.stop_expect(&target);
                let _disk = store.lock_disk();
                if let Ok(Some(root)) = store.root(false) {
                    let _ = store.discard_folder(&root, &target);
                }
            }
        })
        .await
        .context("file task failed")?;
        Err(failure(
            FailureReason::Disabled,
            "This computer does not receive files. Turn it on in the Child app settings.",
        ))
    } else {
        match request {
            Err(_) => Err(invalid("The file request is not valid.")),
            Ok(request) => {
                let mut token = CancelToken {
                    cancelled: Arc::default(),
                    armed: true,
                };
                let cancelled = token.cancelled.clone();
                let working = store.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    let outcome = work(&working, &request, &cancelled);
                    // 待つ側が取り消しで捨てられても、残った予約の期限は見張る。
                    working.watch_idle();
                    outcome
                })
                .await
                .context("file task failed")?;
                token.armed = false;
                outcome
            }
        }
    };
    let frame = match outcome {
        Ok(result) => Frame::new(id, result_kind, serde_json::to_value(result)?),
        Err(error) => error_frame(id, error_kind, &error)?,
    };
    emit(sender, frame).await
}

/// `file_expect` を処理する。
pub(in crate::native_runner) async fn expect(
    sender: &mpsc::Sender<Event>,
    id: u32,
    store: Arc<FileStore>,
    policy: &Policy,
    payload: Value,
) -> Result<()> {
    let kinds = (wire::EXPECT_RESULT, wire::EXPECT_ERROR);
    let allowed = policy.allows_receive_files();
    answer(
        sender,
        id,
        store,
        allowed,
        payload,
        kinds,
        FileStore::expect_file,
    )
    .await
}

/// `file_adopt` を処理する。
pub(in crate::native_runner) async fn adopt(
    sender: &mpsc::Sender<Event>,
    id: u32,
    store: Arc<FileStore>,
    policy: &Policy,
    payload: Value,
) -> Result<()> {
    let kinds = (wire::ADOPT_RESULT, wire::ADOPT_ERROR);
    let allowed = policy.allows_receive_files();
    answer(
        sender,
        id,
        store,
        allowed,
        payload,
        kinds,
        FileStore::adopt_file,
    )
    .await
}

#[cfg(test)]
#[path = "file_adopt_tests.rs"]
mod tests;
