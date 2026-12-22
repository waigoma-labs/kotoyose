//! Host から送られた添付ファイルの受け取り場。
//!
//! ```text
//! <root>/                      Linux は 0700・自分の uid。symlink / junction でない
//!   .kotoyose-child-inbox      Child が作った置き場の目印
//!   <file-id>.part             受け取り中 (0600)。受け取っているプロセスがロックを持つ
//!   <file-id>/<name>           受け取り終えたもの
//!   <file-id>.expect/incoming  直接渡しの受け口。同じ利用者のアプリが書く ([`direct`])
//!   <file-id>.trash            消している途中のもの
//! ```
//!
//! 目印の無いフォルダは、空のときだけ使う。消すのは、目印のある置き場の中の、file-id の形の名前だけ。
//! 転送は再開しない: 失敗・取り消し・切断で `.part` を消し、送り直しは最初から。
//!
//! id・名前・大きさ・sha256 は Host の値でも信用せず、ここで確かめる。パスは Child が組み立てる。

use std::{
    collections::{HashMap, HashSet},
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use kotoyose_domain::safe_file_name;
use kotoyose_protocol::file_adopt as wire_adopt;
use kotoyose_protocol::file_transfer::{
    self as wire, Failure, FailureReason, PutRequest, PutResult, RemoveRequest, RemoveResult,
    TurnFiles,
};
use kotoyose_runtime::{FileDirs, files::identity, secure_files::is_link};
use serde::Deserialize;
use serde_json::Value;
use tokio::{sync::mpsc, task::JoinSet};

use super::emit;
use crate::{frame::Frame, runner::Event, state::Policy};

#[path = "file_adopt.rs"]
mod direct;
pub(in crate::native_runner) use direct::{adopt, expect};

const MARKER: &str = ".kotoyose-child-inbox";
const PART_SUFFIX: &str = ".part";
const TRASH_SUFFIX: &str = ".trash";
const SWEEP_INTERVAL: Duration = Duration::from_secs(86_400);

/// 上限と期限。
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) max_file: u64,
    pub(crate) max_total: u64,
    pub(crate) max_transfers: usize,
    /// 受け取り終えたファイルを、最後に使ってから消すまで。
    pub(crate) retention: Duration,
    /// 次の chunk がこれより長く来ない受け取りは、Host がやめたものとする。
    pub(crate) idle: Duration,
    /// Host がやめた受け取りを探す間隔。
    pub(crate) reap: Duration,
    /// 合計を数えるときに見る項目の数の上限。受け取り場は 1 ファイルに 2 項目なので、普通は届かない。
    pub(crate) max_scanned: usize,
    /// 合計を数えるときに下りる階層の上限。
    pub(crate) max_depth: usize,
    /// 直接渡しの受け口が、これより長く変わらなければ消す。
    pub(crate) expect_idle: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file: wire::MAX_FILE_BYTES,
            max_total: wire::MAX_TOTAL_BYTES,
            max_transfers: wire::MAX_TRANSFERS,
            retention: Duration::from_secs(14 * 86_400),
            idle: Duration::from_secs(120),
            reap: Duration::from_secs(30),
            max_scanned: 100_000,
            max_depth: 64,
            // アプリは複写の間 1 秒ごとに更新時刻を進め、画面は 5 秒進まなければ諦めるので、2 分で足りる。
            expect_idle: Duration::from_secs(120),
        }
    }
}

/// 受け取り場の固定の場所。資格情報のある状態フォルダの外。
fn root_in(windows: bool, var: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let var = |key| {
        var(key)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let base = if windows {
        var("LOCALAPPDATA")
            .or_else(|| var("USERPROFILE").map(|home| home.join("AppData").join("Local")))
    } else {
        var("HOME").map(|home| home.join(".local").join("share"))
    };
    base.filter(|base| base.is_absolute())
        .map(|base| base.join("kotoyose-files"))
}

fn default_root() -> Option<PathBuf> {
    // 試験では利用者の実データに触れない (試験は場所を指定して作る)。
    if cfg!(test) {
        return None;
    }
    root_in(cfg!(windows), |key| std::env::var(key).ok())
}

/// 1 つの Child のプロセスで共有する受け取り場。
pub(crate) struct FileStore {
    root: Option<PathBuf>,
    limits: Limits,
    /// 置き場の中身を調べて変える操作 (作る・名前を付ける・消す) を 1 つずつにする。blocking pool の上だけで持つ。
    disk: Mutex<()>,
    /// 台帳。持っている間は I/O をしない (取り消しは async の thread で取るので、待たせない)。
    /// 両方を持つときは `disk` が先。
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// 受け取り中のファイル。chunk の合間も残る (runner が止まっても失わないように、ここで持つ)。
    slots: HashMap<String, Slot>,
    /// 直接渡しの予約。`slots` と同じ上限で数え、接続が切れても残る (受け口は接続をまたいで使う)。
    expects: HashMap<String, direct::Expected>,
    /// 消せなかった受け口の id (アプリが握っているなど)。見張りの task が消し直す。
    leftovers: HashSet<String>,
    /// turn が使っている id。
    leases: HashMap<String, usize>,
    /// Host がやめた受け取りを探す task が回っている。
    watching: bool,
}

impl State {
    /// 期限や消し直しを見張るものが無いか。
    fn idle(&self) -> bool {
        self.slots.is_empty() && self.expects.is_empty() && self.leftovers.is_empty()
    }
}

struct Slot {
    /// 処理中の chunk を取り消す印。
    cancelled: Arc<AtomicBool>,
    size: u64,
    touched: Instant,
    /// chunk を処理している間は `None`。
    transfer: Option<Transfer>,
}

impl Slot {
    fn busy(request: &PutRequest, cancelled: &Arc<AtomicBool>) -> Self {
        Self {
            cancelled: cancelled.clone(),
            size: request.size,
            touched: Instant::now(),
            transfer: None,
        }
    }
}

struct Transfer {
    part: Part,
    name: String,
    sha256: String,
    size: u64,
    received: u64,
    hash: ring::digest::Context,
}

impl Transfer {
    /// 続きの chunk が、この受け取りの次の分か。
    fn agrees_with(&self, request: &PutRequest) -> Result<(), Failure> {
        if self.name != request.name || self.size != request.size || self.sha256 != request.sha256 {
            return Err(invalid("The pieces of this file do not agree."));
        }
        if self.received != request.offset {
            return Err(failure(
                FailureReason::OffsetMismatch,
                "A piece of the file is missing or out of order.",
            ));
        }
        Ok(())
    }
}

/// 受け取り中のファイル。`keep` を立てずに落とすと消える。
struct Part {
    path: PathBuf,
    /// ロックを持っている。
    file: File,
    keep: bool,
}

impl Drop for Part {
    fn drop(&mut self) {
        // `file` はこの後で閉じる。ロックを持ったまま消すので、次に作られた同じ名前のものは消さない。
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Default for FileStore {
    fn default() -> Self {
        Self::new(default_root(), Limits::default())
    }
}

fn failure(reason: FailureReason, message: impl Into<String>) -> Failure {
    Failure {
        reason,
        message: message.into(),
    }
}

fn storage(error: io::Error) -> Failure {
    // `ErrorKind` の文にはパスが含まれない。
    failure(
        FailureReason::Storage,
        format!(
            "Could not write the file on this computer: {}.",
            error.kind()
        ),
    )
}

fn invalid(message: &str) -> Failure {
    failure(FailureReason::InvalidRequest, message)
}

fn cancelled_failure() -> Failure {
    failure(FailureReason::Unavailable, "The transfer was cancelled.")
}

/// ハイフン付き小文字の uuid の形か。置き場の外を指せる文字は通らない。
fn is_file_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                matches!(byte, b'0'..=b'9' | b'a'..=b'f')
            }
        })
}

fn check_id(id: &str) -> Result<(), Failure> {
    if is_file_id(id) {
        Ok(())
    } else {
        Err(invalid("The file ID is not valid."))
    }
}

/// chunk の中身を確かめ、生バイトを返す。
fn check(request: &PutRequest, limits: &Limits) -> Result<Vec<u8>, Failure> {
    // 自分で直さず、直した後の形だけを受ける (Host の台帳の名前と食い違わないように)。
    if safe_file_name(&request.name) != request.name {
        return Err(invalid("The file name is not allowed."));
    }
    if request.size > limits.max_file {
        return Err(failure(
            FailureReason::TooLarge,
            "The file is larger than this computer accepts.",
        ));
    }
    if request.sha256.len() != 64
        || !request
            .sha256
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(invalid("The SHA-256 of the file is not valid."));
    }
    if request.data.len() > wire::CHUNK_BYTES.div_ceil(3) * 4 {
        return Err(invalid("The piece of the file is too large."));
    }
    let bytes = STANDARD
        .decode(&request.data)
        .map_err(|_| invalid("The piece of the file is not base64."))?;
    if bytes.len() > wire::CHUNK_BYTES {
        return Err(invalid("The piece of the file is too large."));
    }
    let end = request.offset.checked_add(bytes.len() as u64);
    if end.is_none_or(|end| end > request.size || request.last != (end == request.size)) {
        return Err(failure(
            FailureReason::SizeMismatch,
            "The pieces do not add up to the size of the file.",
        ));
    }
    if bytes.is_empty() && !request.last {
        return Err(invalid("The piece of the file is empty."));
    }
    Ok(bytes)
}

fn private_dir() -> DirBuilder {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
}

/// symlink / reparse point を辿らずに開く設定。新しく作るファイルは 0600。
fn no_follow(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT
        options.custom_flags(0x0020_0000);
    }
    options
}

/// 置き場を確かめる。`create` なら、無いときに作って目印を置く。使ってはいけないフォルダは何も変えずに断り、
/// 作らない呼び出しで置き場がまだ無ければ `None`。
fn open_root(path: &Path, create: bool) -> Result<Option<PathBuf>, Failure> {
    let unusable = |detail: &str| {
        failure(
            FailureReason::Storage,
            format!(
                "The folder for received files (kotoyose-files) cannot be used: {detail}. Nothing in it was changed."
            ),
        )
    };
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !create {
                return Ok(None);
            }
            private_dir()
                .recursive(true)
                .create(path)
                .map_err(storage)?;
            fs::symlink_metadata(path).map_err(storage)?
        }
        Err(error) => return Err(storage(error)),
    };
    if !meta.is_dir() || is_link(&meta) {
        return Err(unusable("it is not a folder, or it is a link"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: `geteuid` は引数も失敗も無い。
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err(unusable("it is owned by another user"));
        }
        if meta.mode() & 0o777 != 0o700 {
            return Err(unusable("its permissions are not 0700"));
        }
    }
    let marker = path.join(MARKER);
    if fs::symlink_metadata(&marker).is_err() {
        if !create {
            return Ok(None);
        }
        if fs::read_dir(path).map_err(storage)?.next().is_some() {
            return Err(unusable(
                "it has other files and was not made by the Child app",
            ));
        }
        match no_follow(OpenOptions::new().write(true).create_new(true)).open(&marker) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(storage(error)),
        }
    }
    let marker = fs::symlink_metadata(&marker).map_err(storage)?;
    if !marker.is_file() || is_link(&marker) {
        return Err(unusable("its marker is not a file"));
    }
    // 親の symlink は解決しておく (agent に渡すパスと、隔離実行の mount が食い違わないように)。
    #[cfg(unix)]
    let path = path.canonicalize().map_err(storage)?;
    #[cfg(not(unix))]
    let path = path.to_owned();
    Ok(Some(path))
}

/// symlink / junction を、指している先に触れずに消す。
fn remove_link(path: &Path) -> io::Result<()> {
    fs::remove_file(path).or_else(|_| fs::remove_dir(path))
}

/// 誰も受け取っていない `.part` を消す。残っていれば false (別のプロセスが受け取り中か、ファイルでない)。
fn remove_stale_part(path: &Path) -> io::Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    if is_link(&meta) {
        return remove_link(path).map(|()| true);
    }
    if !meta.is_file() {
        return Ok(false);
    }
    let file = no_follow(OpenOptions::new().read(true).write(true)).open(path)?;
    match file.try_lock() {
        Ok(()) => fs::remove_file(path).map(|()| true),
        Err(fs::TryLockError::WouldBlock) => Ok(false),
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}

/// `<id>/` を `<id>.trash` へ移す。中のファイルが使われていて移せないときは、何も消さずに失敗する。
/// 移したもの (呼ぶ側がロックを外してから消す) を返す。
fn move_to_trash(root: &Path, id: &str) -> io::Result<Option<PathBuf>> {
    let folder = root.join(id);
    let meta = match fs::symlink_metadata(&folder) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if is_link(&meta) {
        remove_link(&folder)?;
        return Ok(None);
    }
    if !meta.is_dir() {
        return Err(io::Error::other("not a folder"));
    }
    let trash = root.join(format!("{id}{TRASH_SUFFIX}"));
    remove_trash(&trash)?;
    fs::rename(&folder, &trash)?;
    Ok(Some(trash))
}

fn remove_trash(path: &Path) -> io::Result<()> {
    remove_until_gone(path, remove_entry)
}

/// `remove` で消す。掃除と `file_remove` が同じ `.trash` を同時に消すことがあるので、相手が先に消した分は
/// 成功にする。
fn remove_until_gone(
    path: &Path,
    mut remove: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let mut retries = 3;
    loop {
        let error = match remove(path) {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        match fs::symlink_metadata(path) {
            Err(gone) if gone.kind() == io::ErrorKind::NotFound => return Ok(()),
            // 中の 1 つを相手が先に消して、残りがある。
            _ if error.kind() == io::ErrorKind::NotFound && retries > 0 => retries -= 1,
            _ => return Err(error),
        }
    }
}

fn remove_entry(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if is_link(&meta) {
        return remove_link(path);
    }
    make_removable(path);
    if meta.is_dir() {
        // `remove_dir_all` は中の symlink / junction を辿らず、それ自体を消す。
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// 消せるように、下の階層まで書き込みを戻す (unix はフォルダの権限、Windows は読み取り専用属性)。
/// link は辿らず、指している先も変えない。失敗は、この後の削除が伝える。
fn make_removable(path: &Path) {
    let mut paths = vec![path.to_owned()];
    while let Some(path) = paths.pop() {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_link(&meta) {
            continue;
        }
        allow_delete(&path, &meta);
        if meta.is_dir()
            && let Ok(entries) = fs::read_dir(&path)
        {
            paths.extend(entries.flatten().map(|entry| entry.path()));
        }
    }
}

#[cfg(unix)]
fn allow_delete(path: &Path, meta: &fs::Metadata) {
    use std::os::unix::fs::PermissionsExt;
    if meta.is_dir() {
        let _ = chmod_no_follow(path, meta.permissions().mode() & 0o7777 | 0o700);
    }
}

#[cfg(not(unix))]
fn allow_delete(path: &Path, meta: &fs::Metadata) {
    let mut permissions = meta.permissions();
    if permissions.readonly() {
        #[allow(
            clippy::permissions_set_readonly_false,
            reason = "Windows では属性を 1 つ外すだけ"
        )]
        permissions.set_readonly(false);
        let _ = fs::set_permissions(path, permissions);
    }
}

/// 最後の要素が link なら、指す先を変えずに失敗する chmod。
#[cfg(unix)]
fn chmod_no_follow(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: `path` は NUL で終わる文字列で、呼び出しの間生きている。
    let result = unsafe {
        libc::fchmodat(
            libc::AT_FDCWD,
            path.as_ptr(),
            mode as libc::mode_t,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// 受け取り終えたファイルを 0400、フォルダを 0500 にする (agent の編集が黙って通らないように)。
/// 権限を持てないファイルシステムでは、そのまま受け取る。
///
/// Windows では読み取り専用属性を付けない。属性は agent が作る写しにも引き継がれ、フォルダの属性は中身を守らない。
#[cfg(unix)]
fn make_read_only(file: &File, folder: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let done = file
        .set_permissions(fs::Permissions::from_mode(0o400))
        .and_then(|()| chmod_no_follow(folder, 0o500));
    if let Err(error) = done {
        tracing::warn!("a received file was left writable: {}", error.kind());
    }
}

/// 更新時刻を今にする。読み取り専用のファイルでもできる開き方をする。
fn touch(path: &Path) -> io::Result<()> {
    let mut options = OpenOptions::new();
    // unix は、持ち主なら読むために開いた handle で変えられる。
    #[cfg(unix)]
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES (書き込みで開くと、読み取り専用のファイルは断られる)。
        options.access_mode(0x0100);
    }
    no_follow(&mut options)
        .open(path)?
        .set_modified(SystemTime::now())
}

/// フォルダの直下の通常ファイル。
fn files_in(folder: &Path) -> impl Iterator<Item = (PathBuf, fs::Metadata)> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let meta = fs::symlink_metadata(entry.path()).ok()?;
            (meta.is_file() && !is_link(&meta)).then(|| (entry.path(), meta))
        })
}

/// 置き場にある通常ファイルの大きさの合計。下の階層と `.trash` も数え、link は辿らない (`receiving` の
/// `.part` は、呼ぶ側が申告の大きさで数えるので除く)。読めない所があるか、多すぎる・深すぎて数えきれないときは
/// `None`。
fn used_bytes(root: &Path, receiving: &[String], limits: &Limits) -> Option<u64> {
    let gone = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
    let mut total = 0u64;
    let mut scanned = 0usize;
    let mut folders = vec![(root.to_owned(), 0)];
    while let Some((folder, depth)) = folders.pop() {
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            // `.trash` は、ロックの外で消している最中のことがある。
            Err(error) if gone(&error) => continue,
            Err(_) => return None,
        };
        for entry in entries {
            let path = entry.ok()?.path();
            scanned += 1;
            if scanned > limits.max_scanned {
                return None;
            }
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(error) if gone(&error) => continue,
                Err(_) => return None,
            };
            if is_link(&meta) {
                continue;
            }
            if meta.is_dir() {
                // 直接渡しの受け口は、呼ぶ側が予約の大きさで数える。
                let expected = depth == 0
                    && path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .and_then(|name| name.strip_suffix(wire_adopt::EXPECT_SUFFIX))
                        .is_some_and(|id| receiving.iter().any(|active| active == id));
                if expected {
                    continue;
                }
                if depth >= limits.max_depth {
                    return None;
                }
                folders.push((path, depth + 1));
                continue;
            }
            let reserved = depth == 0
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .and_then(|name| name.strip_suffix(PART_SUFFIX))
                    .is_some_and(|id| receiving.iter().any(|active| active == id));
            if !reserved {
                total = total.saturating_add(meta.len());
            }
        }
    }
    Some(total)
}

/// `path` が、`own` の実体 ([`identity`]) そのものを指しているか。
fn is_same_file(own: &str, path: &Path, size: u64) -> bool {
    // 特殊ファイルに差し替わっていても開くところで止まらないように、先に種類を見る。
    let plain = fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file() && !is_link(&meta) && meta.len() == size);
    plain
        && no_follow(OpenOptions::new().read(true))
            .open(path)
            .is_ok_and(|opened| identity(&opened).as_deref() == Some(own))
}

/// `.part` を `<id>/<name>` にする。`<id>` は新しく作るので、上書きは起きない。
fn publish(root: &Path, id: &str, transfer: &mut Transfer) -> Result<PathBuf, Failure> {
    let changed = || {
        failure(
            FailureReason::Storage,
            "The file changed while it was being received.",
        )
    };
    // 名前を変える前に控える。
    let own = identity(&transfer.part.file).ok_or_else(changed)?;
    if !is_same_file(&own, &transfer.part.path, transfer.size) {
        return Err(changed());
    }
    let folder = root.join(id);
    private_dir().create(&folder).map_err(storage)?;
    let target = folder.join(&transfer.name);
    if let Err(error) = fs::rename(&transfer.part.path, &target) {
        let _ = fs::remove_dir(&folder);
        return Err(storage(error));
    }
    // 名前を変える間に差し替わった場合も出さない。
    if !is_same_file(&own, &target, transfer.size) {
        let _ = fs::remove_file(&target);
        let _ = fs::remove_dir(&folder);
        return Err(changed());
    }
    transfer.part.keep = true;
    #[cfg(unix)]
    make_read_only(&transfer.part.file, &folder);
    // 名前の変更も書き出しておく (Host は、受け取れたと聞くと自分の控えを消す)。
    // フォルダの fsync ができないファイルシステムもあるので、失敗しても受け取りは成功にする。
    #[cfg(unix)]
    for folder in [folder.as_path(), root] {
        let _ = File::open(folder).and_then(|folder| folder.sync_all());
    }
    Ok(target)
}

/// 新しい `.part` を作ってロックする。前の受け取りの残りは消す。
fn new_part(root: &Path, id: &str) -> Result<Part, Failure> {
    let path = root.join(format!("{id}{PART_SUFFIX}"));
    let busy = || failure(FailureReason::Busy, "This file is already being received.");
    if !remove_stale_part(&path).map_err(storage)? {
        return Err(busy());
    }
    let file = no_follow(OpenOptions::new().write(true).create_new(true))
        .open(&path)
        .map_err(storage)?;
    let locked = file.try_lock();
    let part = Part {
        path,
        file,
        keep: false,
    };
    locked.map_err(|_| busy())?;
    Ok(part)
}

impl FileStore {
    /// 受け取り場。置き場を決められない環境では None。
    pub(super) fn directory(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub(crate) fn new(root: Option<PathBuf>, limits: Limits) -> Self {
        Self {
            root,
            limits,
            disk: Mutex::default(),
            state: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("file store")
    }

    fn lock_disk(&self) -> MutexGuard<'_, ()> {
        self.disk.lock().expect("file store disk")
    }

    /// Host がやめた受け取りを捨てる。
    fn drop_idle(&self) {
        let idle = self.limits.idle;
        let stale = {
            let mut state = self.lock();
            let ids: Vec<_> = state
                .slots
                .iter()
                .filter(|(_, slot)| slot.transfer.is_some() && slot.touched.elapsed() >= idle)
                .map(|(id, _)| id.clone())
                .collect();
            ids.iter()
                .filter_map(|id| state.slots.remove(id))
                .collect::<Vec<_>>()
        };
        // ファイルを消すのはロックの外。
        drop(stale);
    }

    /// Host が何も言わずにやめた受け取りを消す task を回す。受け取り中のものがある間だけ回る。
    fn watch_idle(self: &Arc<Self>) {
        {
            let mut state = self.lock();
            if state.watching || state.idle() {
                return;
            }
            state.watching = true;
        }
        let store = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(store.limits.reap).await;
                let reaping = store.clone();
                if tokio::task::spawn_blocking(move || {
                    reaping.drop_idle();
                    reaping.reap_waiting();
                })
                .await
                .is_err()
                {
                    tracing::warn!("cleaning up abandoned files failed");
                }
                let mut state = store.lock();
                if state.idle() {
                    state.watching = false;
                    break;
                }
            }
        });
    }

    fn root(&self, create: bool) -> Result<Option<PathBuf>, Failure> {
        let path = self.root.as_deref().ok_or_else(|| {
            failure(
                FailureReason::Storage,
                "This computer has no folder to receive files in.",
            )
        })?;
        open_root(path, create)
    }

    /// chunk を 1 つ受ける。`cancelled` が立っていれば、何も残さない。同期の I/O なので blocking pool で呼ぶ。
    pub(crate) fn put(
        &self,
        request: &PutRequest,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<PutResult, Failure> {
        check_id(&request.id)?;
        let bytes = check(request, &self.limits).inspect_err(|_| self.abort(&request.id))?;
        let mut transfer = self.begin(request, cancelled)?;
        if let Err(error) = transfer.part.file.write_all(&bytes) {
            self.release(&request.id, transfer, cancelled);
            return Err(storage(error));
        }
        transfer.hash.update(&bytes);
        transfer.received += bytes.len() as u64;
        let received = transfer.received;
        let path = if request.last {
            Some(self.complete(&request.id, transfer, cancelled)?)
        } else {
            self.keep(&request.id, transfer, cancelled)?;
            None
        };
        Ok(PutResult {
            id: request.id.clone(),
            received,
            path,
        })
    }

    /// この chunk を書く相手を取り出す (`offset` が 0 なら最初から作る)。
    fn begin(
        &self,
        request: &PutRequest,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<Transfer, Failure> {
        let id = request.id.as_str();
        // 最初の chunk は、上限の確認から枠を取るまでを 1 つずつにする。
        let _disk = (request.offset == 0).then(|| self.lock_disk());
        let previous = {
            let mut state = self.lock();
            if cancelled.load(Ordering::SeqCst) {
                return Err(cancelled_failure());
            }
            if state
                .slots
                .get(id)
                .is_some_and(|slot| slot.transfer.is_none())
            {
                return Err(failure(
                    FailureReason::Busy,
                    "Another piece of this file is still being written.",
                ));
            }
            let previous = state.slots.remove(id).and_then(|slot| slot.transfer);
            if request.offset != 0 {
                // 続きの chunk は、取り出しと枠の確保を同じロックの中で行う。
                if let Some(transfer) = &previous
                    && transfer.agrees_with(request).is_ok()
                {
                    state
                        .slots
                        .insert(id.to_owned(), Slot::busy(request, cancelled));
                }
            }
            previous
        };
        if request.offset != 0 {
            let Some(transfer) = previous else {
                return Err(failure(
                    FailureReason::OffsetMismatch,
                    "This transfer is no longer here. Send the file again from the start.",
                ));
            };
            // 合わなければ、ここで落として消す。
            return transfer.agrees_with(request).map(|()| transfer);
        }
        // 送り直しは最初から。前の受け取りは消す。
        drop(previous);
        let transfer = self.create(request)?;
        let mut state = self.lock();
        if cancelled.load(Ordering::SeqCst) {
            return Err(cancelled_failure());
        }
        state
            .slots
            .insert(id.to_owned(), Slot::busy(request, cancelled));
        Ok(transfer)
    }

    /// 新しい受け取りを作る。`disk` を持って呼ぶ。
    fn create(&self, request: &PutRequest) -> Result<Transfer, Failure> {
        let root = self.root(true)?.expect("created root");
        let id = request.id.as_str();
        if fs::symlink_metadata(root.join(id)).is_ok() {
            return Err(failure(
                FailureReason::Exists,
                "This file was already received.",
            ));
        }
        if self.lock().expects.contains_key(id) {
            return Err(failure(
                FailureReason::Exists,
                "This file is already waiting to be received.",
            ));
        }
        self.admit(&root, request.size)?;
        Ok(Transfer {
            part: new_part(&root, id)?,
            name: request.name.clone(),
            sha256: request.sha256.clone(),
            size: request.size,
            received: 0,
            hash: ring::digest::Context::new(&ring::digest::SHA256),
        })
    }

    /// `size` のファイルをもう 1 つ受け取れるか (同時数と合計)。`disk` を持って呼ぶ。
    fn admit(&self, root: &Path, size: u64) -> Result<(), Failure> {
        self.drop_idle();
        self.reap_expects(root, SystemTime::now());
        let (active, reserved): (Vec<_>, u64) = {
            let state = self.lock();
            (
                state
                    .slots
                    .keys()
                    .chain(state.expects.keys())
                    .cloned()
                    .collect(),
                state
                    .slots
                    .values()
                    .map(|slot| slot.size)
                    .chain(state.expects.values().map(|expected| expected.size))
                    .sum(),
            )
        };
        if active.len() >= self.limits.max_transfers {
            return Err(failure(
                FailureReason::Busy,
                "This computer is already receiving as many files as it can.",
            ));
        }
        let used = used_bytes(root, &active, &self.limits).ok_or_else(|| {
            failure(
                FailureReason::Storage,
                "The folder for received files on this computer could not be measured.",
            )
        })?;
        if used.saturating_add(reserved).saturating_add(size) > self.limits.max_total {
            return Err(failure(
                FailureReason::Quota,
                "The folder for received files on this computer is full.",
            ));
        }
        Ok(())
    }

    /// 書き終えた chunk の受け取りを戻す。取り消されていたら捨てる。
    fn keep(
        &self,
        id: &str,
        transfer: Transfer,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<(), Failure> {
        {
            let mut state = self.lock();
            if let Some(slot) = state.slots.get_mut(id)
                && !cancelled.load(Ordering::SeqCst)
            {
                slot.transfer = Some(transfer);
                slot.touched = Instant::now();
                return Ok(());
            }
        }
        self.release(id, transfer, cancelled);
        Err(cancelled_failure())
    }

    /// 受け取りをやめる。`.part` を消してから、枠を空ける。
    fn release(&self, id: &str, transfer: Transfer, cancelled: &Arc<AtomicBool>) {
        drop(transfer);
        let mut state = self.lock();
        if state
            .slots
            .get(id)
            .is_some_and(|slot| Arc::ptr_eq(&slot.cancelled, cancelled))
        {
            state.slots.remove(id);
        }
    }

    /// sha256 を照合して、`<id>/<name>` にする。
    fn complete(
        &self,
        id: &str,
        mut transfer: Transfer,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<String, Failure> {
        let digest = transfer.hash.clone().finish();
        let digest: String = digest
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let checked = if digest != transfer.sha256 {
            Err(failure(
                FailureReason::Sha256Mismatch,
                "The received file does not match its SHA-256.",
            ))
        } else {
            // 時間がかかるので、ロックの外で書き出す。
            transfer.part.file.sync_all().map_err(storage)
        };
        if let Err(error) = checked {
            self.release(id, transfer, cancelled);
            return Err(error);
        }
        // `file_remove` と掃除を、名前の確定まで待たせる。
        let disk = self.lock_disk();
        let published = if cancelled.load(Ordering::SeqCst) {
            Err(cancelled_failure())
        } else {
            self.root(false).and_then(|root| {
                let root = root.ok_or_else(|| {
                    failure(
                        FailureReason::Storage,
                        "The folder for received files is gone.",
                    )
                })?;
                publish(&root, id, &mut transfer)
            })
        };
        self.release(id, transfer, cancelled);
        drop(disk);
        let path = published?;
        path.into_os_string().into_string().map_err(|_| {
            failure(
                FailureReason::Storage,
                "The path of the file is not valid text.",
            )
        })
    }

    /// `id` の受け取りをやめる。chunk を処理中なら、終わるところで消える。受け取り終えたものは残す。
    pub(crate) fn abort(&self, id: &str) {
        let slot = abort_in(&mut self.lock(), id);
        drop(slot);
    }

    /// `cancelled` の chunk が残した受け取りをやめる。同じ id の新しい受け取りには触れない。
    fn abort_chunk(&self, id: &str, cancelled: &Arc<AtomicBool>) {
        let slot = {
            let mut state = self.lock();
            cancelled.store(true, Ordering::SeqCst);
            state
                .slots
                .get(id)
                .is_some_and(|slot| Arc::ptr_eq(&slot.cancelled, cancelled))
                .then(|| abort_in(&mut state, id))
        };
        drop(slot);
    }

    /// Host との接続が終わった。受け取り中のものは、すべてやめる。
    pub(crate) fn close_session(&self) {
        let slots = {
            let mut state = self.lock();
            let ids: Vec<_> = state.slots.keys().cloned().collect();
            ids.iter()
                .filter_map(|id| abort_in(&mut state, id))
                .collect::<Vec<_>>()
        };
        drop(slots);
    }

    /// `id` の受け取り中のものと、受け取り終えたものを消す。無ければ何もしない。
    pub(crate) fn remove(&self, id: &str) -> Result<(), Failure> {
        check_id(id)?;
        let remove_failed = |error: io::Error| {
            failure(
                FailureReason::Storage,
                format!("Could not delete the file: {}.", error.kind()),
            )
        };
        let (trash, waiting) = {
            // 直接渡しの受け口は、進行中の複写を止めて終わるのを待ってから消す。待つのは `disk` を持つ前。
            // `disk` を持つ `file_expect` が後から予約を入れることがあるので、持った後にもう一度見る。
            let _disk = loop {
                self.stop_expect(id);
                let disk = self.lock_disk();
                if !self.lock().expects.contains_key(id) {
                    break disk;
                }
            };
            let slot = {
                let mut state = self.lock();
                if state.leases.contains_key(id) {
                    return Err(failure(FailureReason::InUse, "A turn is using this file."));
                }
                abort_in(&mut state, id)
            };
            drop(slot);
            let Some(root) = self.root(false)? else {
                return Ok(());
            };
            remove_stale_part(&root.join(format!("{id}{PART_SUFFIX}"))).map_err(remove_failed)?;
            // 受け口を消せなくても、受け取り終えたものは消してから、失敗を返す。
            let waiting = self.discard_folder(&root, id);
            (move_to_trash(&root, id).map_err(remove_failed)?, waiting)
        };
        trash
            .map_or(Ok(()), |trash| remove_trash(&trash))
            .and(waiting)
            .map_err(remove_failed)
    }

    /// 期限の切れたファイルと受け口、誰も受け取っていない `.part` を消す。置き場でないフォルダには触れない。
    /// 期限を待っている受け口が残っていれば true。
    pub(crate) fn sweep(&self, now: SystemTime) -> bool {
        let root = match self.root.as_deref().map(|path| open_root(path, false)) {
            Some(Ok(Some(root))) => root,
            Some(Err(error)) => {
                tracing::warn!("received files were not cleaned up: {}", error.message);
                return false;
            }
            _ => return false,
        };
        let mut trash = Vec::new();
        let mut waiting = false;
        {
            let _disk = self.lock_disk();
            self.drop_idle();
            self.reap_expects(&root, now);
            let (receiving, leased): (Vec<_>, Vec<_>) = {
                let state = self.lock();
                (
                    state.slots.keys().cloned().collect(),
                    state.leases.keys().cloned().collect(),
                )
            };
            let Ok(entries) = fs::read_dir(&root) else {
                return false;
            };
            for entry in entries.flatten() {
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if let Some(id) = name.strip_suffix(PART_SUFFIX) {
                    if is_file_id(id) && !receiving.iter().any(|active| active == id) {
                        let _ = remove_stale_part(&entry.path());
                    }
                } else if let Some(id) = name.strip_suffix(TRASH_SUFFIX) {
                    if is_file_id(id) {
                        trash.push(entry.path());
                    }
                } else if let Some(id) = name.strip_suffix(wire_adopt::EXPECT_SUFFIX) {
                    if is_file_id(id) {
                        waiting |= self.sweep_expect(&root, id, now);
                    }
                } else if is_file_id(&name)
                    && !leased.contains(&name)
                    && !receiving.contains(&name)
                    && self.expired(&entry.path(), now)
                    && let Ok(Some(moved)) = move_to_trash(&root, &name)
                {
                    trash.push(moved);
                }
            }
        }
        for path in trash {
            if let Err(error) = remove_trash(&path) {
                tracing::warn!("a received file was not deleted: {}", error.kind());
            }
        }
        waiting
    }

    /// フォルダと中のファイルの、いちばん新しい更新時刻が保持の期限より前か。
    fn expired(&self, folder: &Path, now: SystemTime) -> bool {
        let Ok(meta) = fs::symlink_metadata(folder) else {
            return false;
        };
        files_in(folder)
            .map(|(_, meta)| meta)
            .chain([meta])
            .filter_map(|meta| meta.modified().ok())
            .max()
            .and_then(|newest| now.duration_since(newest).ok())
            .is_some_and(|age| age >= self.limits.retention)
    }

    /// turn に見せるファイルを借りる。`files` は 1 つでも無ければ失敗し、`earlier_files` は残っているものだけ。
    /// 同期の I/O なので blocking pool で呼ぶ。
    pub(crate) fn attach(self: &Arc<Self>, request: &TurnFiles) -> Result<Attached, Failure> {
        let mut wanted: Vec<(&str, bool)> = Vec::new();
        for (ids, required) in [(&request.files, true), (&request.earlier_files, false)] {
            for id in ids {
                check_id(id)?;
                if !wanted.iter().any(|(seen, _)| seen == id) {
                    wanted.push((id, required));
                }
            }
        }
        if wanted.len() > wire::MAX_TURN_FILES {
            return Err(invalid("Too many attached files for one turn."));
        }
        let mut attached = Attached::default();
        for (id, required) in wanted {
            match self.lease(id) {
                Ok(lease) => attached.add(lease),
                // ここで抜けると、借りた分は落ちて返る。
                Err(error) if required => return Err(error),
                Err(error) => tracing::debug!("an earlier file is not shown: {}", error.message),
            }
        }
        Ok(attached)
    }

    /// turn が `id` のファイルを使う。返り値を持つ間は消さない。期限は、ここから数え直す。
    pub(crate) fn lease(self: &Arc<Self>, id: &str) -> Result<Lease, Failure> {
        check_id(id)?;
        let missing = || {
            failure(
                FailureReason::Storage,
                kotoyose_protocol::file_transfer::ATTACHED_FILE_GONE,
            )
        };
        // 掃除と `file_remove` を、借りた印が付くまで待たせる。
        let _disk = self.lock_disk();
        let dir = self.root(false)?.ok_or_else(missing)?.join(id);
        let meta = fs::symlink_metadata(&dir).map_err(|_| missing())?;
        if !meta.is_dir() || is_link(&meta) || files_in(&dir).next().is_none() {
            return Err(missing());
        }
        for (path, _) in files_in(&dir) {
            if let Err(error) = touch(&path) {
                tracing::warn!("a received file may expire early: {}", error.kind());
            }
        }
        *self.lock().leases.entry(id.to_owned()).or_default() += 1;
        Ok(Lease {
            store: self.clone(),
            id: id.to_owned(),
            dir,
        })
    }
}

/// 受け取りをやめる印を付ける。chunk を処理中でなければ枠を外して返す (呼ぶ側がロックの外で落とす)。
fn abort_in(state: &mut State, id: &str) -> Option<Slot> {
    let slot = state.slots.get(id)?;
    if slot.transfer.is_some() {
        return state.slots.remove(id);
    }
    slot.cancelled.store(true, Ordering::SeqCst);
    None
}

/// turn の agent に見せる受け取りファイル。持っている間は、掃除と `file_remove` が消さない。
#[derive(Default)]
pub(crate) struct Attached {
    pub(crate) dirs: FileDirs,
    leases: Vec<Lease>,
}

impl Attached {
    fn add(&mut self, lease: Lease) {
        // どの貸し出しも、同じ置き場の直下。
        if let Some(root) = lease.dir().parent() {
            self.dirs.root = root.to_owned();
        }
        self.dirs.dirs.push(lease.dir().to_owned());
        self.leases.push(lease);
    }
}

/// turn の要求が指す受け取りファイルを借りる。パスは id と Child の置き場から作り、要求にあるパスは読まない。
/// 受け取りを切った後でも、持っているファイルは見せる。
pub(super) async fn attach_to_turn(store: Arc<FileStore>, payload: &Value) -> Result<Attached> {
    let request = TurnFiles::deserialize(payload).context("invalid files")?;
    if request == TurnFiles::default() {
        return Ok(Attached::default());
    }
    // openai の接続には、ファイルを読む道具が無い。
    if matches!(
        payload["route"]["driver"].as_str(),
        Some("openai" | "openai.chat")
    ) {
        ensure!(
            request.files.is_empty(),
            "This connection cannot read attached files."
        );
        return Ok(Attached::default());
    }
    tokio::task::spawn_blocking(move || store.attach(&request))
        .await
        .context("file task failed")?
        .map_err(|error| anyhow::anyhow!(error.message))
}

/// turn が使っているファイル。落とすと消せるようになる。
pub(crate) struct Lease {
    store: Arc<FileStore>,
    id: String,
    dir: PathBuf,
}

impl Lease {
    /// ファイル 1 つだけを置いたフォルダ (agent に見せるのはこの単位)。
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.store.lock();
        if let Some(count) = state.leases.get_mut(&self.id) {
            *count -= 1;
            if *count == 0 {
                state.leases.remove(&self.id);
            }
        }
    }
}

/// 起動時と 1 日ごとの掃除。Host につながっていなくても回る。返り値を落とすと止まる。
pub(crate) fn sweep_daily(store: Arc<FileStore>) -> JoinSet<()> {
    let mut tasks = JoinSet::new();
    tasks.spawn(async move {
        loop {
            let sweeping = store.clone();
            let waiting = tokio::task::spawn_blocking(move || sweeping.sweep(SystemTime::now()))
                .await
                .unwrap_or_else(|_| {
                    tracing::warn!("cleaning up received files failed");
                    false
                });
            // 前の起動が残した受け口は、1 日後を待たずに期限で消す。
            let wait = if waiting {
                store.limits.expect_idle
            } else {
                SWEEP_INTERVAL
            };
            tokio::time::sleep(wait).await;
        }
    });
    tasks
}

/// `file_put` の payload から id だけを読む (データは読み飛ばす)。
#[derive(Deserialize)]
pub(crate) struct TransferId {
    pub(crate) id: String,
}

/// chunk の処理が途中で捨てられた (取り消し・runner の停止) ときに、受け取りをやめる。
struct CancelGuard {
    store: Arc<FileStore>,
    id: String,
    cancelled: Arc<AtomicBool>,
    armed: bool,
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if self.armed {
            self.store.abort_chunk(&self.id, &self.cancelled);
        }
    }
}

fn error_frame(id: u32, kind: &str, error: &Failure) -> Result<Frame> {
    Ok(Frame::new(id, kind, serde_json::to_value(error)?))
}

/// `file_put` を処理する。復号・ハッシュ・書き込みは blocking pool で行い、turn や heartbeat を止めない。
pub(super) async fn put(
    sender: &mpsc::Sender<Event>,
    id: u32,
    store: Arc<FileStore>,
    policy: &Policy,
    payload: Value,
) -> Result<()> {
    let transfer = payload["id"].as_str().unwrap_or_default().to_owned();
    let request = if policy.allows_receive_files() {
        serde_json::from_value::<PutRequest>(payload)
            .map_err(|_| invalid("The file_put request is not valid."))
    } else {
        Err(failure(
            FailureReason::Disabled,
            "This computer does not receive files. Turn it on in the Child app settings.",
        ))
    };
    let outcome = match request {
        Ok(request) => {
            let mut guard = CancelGuard {
                store: store.clone(),
                id: request.id.clone(),
                cancelled: Arc::default(),
                armed: true,
            };
            let cancelled = guard.cancelled.clone();
            let writing = store.clone();
            let outcome = tokio::task::spawn_blocking(move || writing.put(&request, &cancelled))
                .await
                .context("file task failed")?;
            guard.armed = false;
            store.watch_idle();
            outcome
        }
        Err(error) => {
            store.abort(&transfer);
            Err(error)
        }
    };
    let frame = match outcome {
        Ok(result) => Frame::new(id, wire::PUT_RESULT, serde_json::to_value(result)?),
        Err(error) => error_frame(id, wire::PUT_ERROR, &error)?,
    };
    emit(sender, frame).await
}

/// `file_remove` を処理する。受け取りを止めた後でも、片付けはできる。
pub(super) async fn remove(
    sender: &mpsc::Sender<Event>,
    id: u32,
    store: Arc<FileStore>,
    payload: Value,
) -> Result<()> {
    let outcome = match serde_json::from_value::<RemoveRequest>(payload) {
        Ok(request) => tokio::task::spawn_blocking(move || {
            let removed = store.remove(&request.id);
            // 消せなかった受け口があれば、見張りの task が消し直す。
            store.watch_idle();
            removed.map(|()| RemoveResult { id: request.id })
        })
        .await
        .context("file task failed")?,
        Err(_) => Err(invalid("The file_remove request is not valid.")),
    };
    let frame = match outcome {
        Ok(result) => Frame::new(id, wire::REMOVE_RESULT, serde_json::to_value(result)?),
        Err(error) => error_frame(id, wire::REMOVE_ERROR, &error)?,
    };
    emit(sender, frame).await
}

#[cfg(test)]
#[path = "file_receive_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "turn_files_tests.rs"]
mod turn_files_tests;
