//! 受け取りフォルダのファイル操作。
//!
//! ```text
//! <root>/                 0700、自分の uid、symlink でない (でなければ使わずに断る)
//!   .lock                 使っている Host が flock で持つ
//!   .inbox-id             置き場の目印 (`<uuid>`。メモリ版の Host が作った置き場は `memory:<uuid>`)
//!   <file-id>.part        受け取り中 (0600)
//!   <file-id>/<name>      受け取り終えたもの (Unix は 0500 / 0400。agent が黙って書き換えないように)
//! ```
//!
//! 作るものはすべて「無いときだけ」作り、開くときは symlink を辿らない。目印の無いフォルダは、空のときだけ
//! 置き場にする。消すのは、持ち主を確かめた置き場の、名前が file-id の形のものだけなので、
//! `KOTOYOSE_INBOX_DIR` を誤ってもほかのデータは消えない。

use std::{
    fs::{DirBuilder, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

const LOCK_FILE: &str = ".lock";
const MARKER_FILE: &str = ".inbox-id";
/// 目印を書きかけのまま残したもの。空かどうかの判定では数えず、次に書くときに上書きする。
const MARKER_TEMP: &str = ".inbox-id.tmp";
const MEMORY_PREFIX: &str = "memory:";
const PART_SUFFIX: &str = ".part";

/// 置き場を使えない理由。
#[derive(Debug)]
pub(super) enum RootError {
    /// 別の Host が使っている。
    Busy,
    /// 目印が無いのに空でない。Kotoyose のものと確かめられない。
    NotEmpty,
    /// 別の保存先 (DB) の置き場。
    Foreign,
    Unusable(String),
}

fn unusable(error: impl std::fmt::Display) -> RootError {
    RootError::Unusable(error.to_string())
}

/// 置き場の目印。どの保存先の置き場かを見分ける。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Marker {
    pub id: String,
    /// メモリ版の Host が作った置き場。台帳が再起動で消えるので、登録では確かめられない。
    pub memory: bool,
}

impl Marker {
    fn parse(text: &str) -> Option<Self> {
        let text = text.strip_suffix('\n').unwrap_or(text);
        let (id, memory) = match text.strip_prefix(MEMORY_PREFIX) {
            Some(id) => (id, true),
            None => (text, false),
        };
        is_file_id(id).then(|| Self {
            id: id.to_owned(),
            memory,
        })
    }

    fn text(&self) -> String {
        let prefix = if self.memory { MEMORY_PREFIX } else { "" };
        format!("{prefix}{}\n", self.id)
    }
}

/// ロックは取れたが、持ち主 (目印) をまだ確かめていない置き場。ここからは何も消さない。
pub(super) struct Locked {
    path: PathBuf,
    lock: File,
}

impl Locked {
    /// `base` を確かめ (無ければ 0700 で作り)、ロックを取る。
    pub(super) fn acquire(base: &Path) -> Result<Self, RootError> {
        // 末尾の `/` があると symlink の先を調べてしまうので、要素に分けて組み直す。
        let base: PathBuf = std::path::absolute(base)
            .map_err(unusable)?
            .components()
            .collect();
        create_dir(&base)?;
        check_dir(&base)?;
        // agent へ渡すパスと隔離実行の mount が食い違わないよう、親の symlink は解決しておく。
        #[cfg(unix)]
        let base = base.canonicalize().map_err(unusable)?;
        let lock = no_follow(OpenOptions::new().read(true).write(true).create(true))
            .open(base.join(LOCK_FILE))
            .map_err(unusable)?;
        match lock.try_lock() {
            Ok(()) => Ok(Self { path: base, lock }),
            Err(std::fs::TryLockError::WouldBlock) => Err(RootError::Busy),
            Err(std::fs::TryLockError::Error(error)) => Err(unusable(error)),
        }
    }

    /// 目印。無ければ `None`。読めない・形が違うものは、使わない理由にする。
    pub(super) fn marker(&self) -> Result<Option<Marker>, RootError> {
        read_marker(&self.path)
    }

    /// 自分が作るもの (ロックと書きかけの目印) のほかに何も無いか。
    pub(super) fn is_empty(&self) -> Result<bool, RootError> {
        for entry in std::fs::read_dir(&self.path).map_err(unusable)? {
            let name = entry.map_err(unusable)?.file_name();
            if name != LOCK_FILE && name != MARKER_TEMP {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// 目印を書く。書きかけが目印として読まれないように、別名で書いてから名前を替える。
    pub(super) fn write_marker(&self, marker: &Marker) -> Result<(), RootError> {
        let temp = self.path.join(MARKER_TEMP);
        let mut file = no_follow(OpenOptions::new().write(true).create(true).truncate(true))
            .open(&temp)
            .map_err(unusable)?;
        file.write_all(marker.text().as_bytes()).map_err(unusable)?;
        file.sync_all().map_err(unusable)?;
        std::fs::rename(&temp, self.path.join(MARKER_FILE)).map_err(unusable)
    }

    /// 持ち主を確かめた置き場にする。
    pub(super) fn into_root(self, marker: Marker) -> Root {
        Root {
            path: self.path,
            lock: self.lock,
            marker,
        }
    }
}

/// ロックを持ち、持ち主を確かめた置き場。落とすとロックが外れる。
pub(super) struct Root {
    path: PathBuf,
    lock: File,
    marker: Marker,
}

impl Root {
    /// 置き場の id。台帳の行の `inbox` と同じ値。
    pub(super) fn id(&self) -> &str {
        &self.marker.id
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// `id` のできあがったファイルの実パス。`name`・`size` のとおりの実ファイルでなければ `None`。
    pub(super) fn published(&self, id: &str, name: &str, size: u64) -> Option<PathBuf> {
        let folder = self.path.join(id);
        let file = folder.join(name);
        let meta = std::fs::symlink_metadata(&file).ok()?;
        (is_file_id(id) && is_real_dir(&folder) && meta.is_file() && meta.len() == size)
            .then_some(file)
    }

    /// 開いた後に置き場が消されたり差し替えられたりしていないか。持っているロックが今の `.lock` の
    /// ものでなければ、別の Host が使えてしまうので開き直す。
    pub(super) fn is_intact(&self) -> bool {
        check_dir(&self.path).is_ok()
            && holds_lock(&self.lock, &self.path.join(LOCK_FILE))
            && read_marker(&self.path).is_ok_and(|marker| marker.as_ref() == Some(&self.marker))
    }

    fn part(&self, id: &str) -> PathBuf {
        self.path.join(format!("{id}{PART_SUFFIX}"))
    }

    pub(super) fn create_part(&self, id: &str) -> io::Result<()> {
        no_follow(OpenOptions::new().write(true).create_new(true))
            .open(self.part(id))
            .map(drop)
    }

    /// `offset` から書く。前の書き込みが途中で失敗して残った分は、先に切り捨てる。
    pub(super) fn write_at(&self, id: &str, offset: u64, bytes: &[u8]) -> io::Result<()> {
        let mut file = self.open_part(id)?;
        file.set_len(offset)?;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(bytes)
    }

    fn open_part(&self, id: &str) -> io::Result<File> {
        let file = no_follow(OpenOptions::new().write(true)).open(self.part(id))?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("the part is not a regular file"));
        }
        Ok(file)
    }

    /// 受け取った `.part` を `<id>/<name>` にする。`<id>` は新しく作るので、上書きは起きない。
    pub(super) fn publish(&self, id: &str, name: &str) -> io::Result<PathBuf> {
        let part = self.open_part(id)?;
        part.sync_all()?;
        let folder = self.path.join(id);
        private_dir().create(&folder)?;
        let target = folder.join(name);
        if let Err(error) = std::fs::rename(self.part(id), &target) {
            let _ = std::fs::remove_dir(&folder);
            return Err(error);
        }
        // agent の編集や置き換えが黙って通らないようにする。
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            part.set_permissions(std::fs::Permissions::from_mode(0o400))?;
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500))?;
        }
        Ok(target)
    }

    /// `id` の受け取り中のファイルと、できあがったフォルダを消す。無ければ何もしない。
    pub(super) fn remove(&self, id: &str) -> io::Result<()> {
        // id は file-id の形だけを受け付ける (置き場の外を指せないようにする)。
        if !is_file_id(id) {
            return Ok(());
        }
        ignore_missing(std::fs::remove_file(self.part(id)))?;
        let folder = self.path.join(id);
        // 受け取り終えたフォルダは書き込めないので、戻してから消す。
        #[cfg(unix)]
        if is_real_dir(&folder) {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
        }
        // `remove_dir_all` は symlink を辿らず、symlink そのものを消す。
        ignore_missing(std::fs::remove_dir_all(folder))
    }

    /// `id` の受け取り中のファイルと、できあがったフォルダの中のファイルの大きさ。symlink は辿らない。
    pub(super) fn size_of(&self, id: &str) -> u64 {
        let file_size = |path: PathBuf| {
            std::fs::symlink_metadata(path)
                .ok()
                .filter(|meta| meta.is_file())
                .map_or(0, |meta| meta.len())
        };
        let folder = self.path.join(id);
        let published = is_real_dir(&folder)
            .then(|| std::fs::read_dir(&folder).ok())
            .flatten()
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| file_size(entry.path()))
            .sum::<u64>();
        file_size(self.part(id)) + published
    }

    /// 置き場にある file-id の形のものと、その更新時刻。
    pub(super) fn entries(&self) -> Vec<(String, SystemTime)> {
        let Ok(entries) = std::fs::read_dir(&self.path) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let id = name.strip_suffix(PART_SUFFIX).unwrap_or(&name);
                if !is_file_id(id) {
                    return None;
                }
                let modified = entry.metadata().and_then(|meta| meta.modified()).ok()?;
                Some((id.to_owned(), modified))
            })
            .collect()
    }
}

/// uuid の、ハイフン付き小文字の形か。
pub(super) fn is_file_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id)
}

fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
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

/// 新しく作るファイルは 0600 にし、symlink は辿らない。
fn no_follow(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options
}

/// 目印を読む。無ければ `None`。
fn read_marker(root: &Path) -> Result<Option<Marker>, RootError> {
    let file = match no_follow(OpenOptions::new().read(true)).open(root.join(MARKER_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unusable(format!("cannot read its marker: {error}"))),
    };
    let invalid = || unusable("its marker is not a Kotoyose marker");
    if !file.metadata().map_err(unusable)?.is_file() {
        return Err(invalid());
    }
    let mut text = String::new();
    file.take(128)
        .read_to_string(&mut text)
        .map_err(|_| invalid())?;
    Marker::parse(&text).map(Some).ok_or_else(invalid)
}

/// 持っている `lock` が、今 `path` にあるファイルそのものか。
fn holds_lock(lock: &File, path: &Path) -> bool {
    let Ok(current) = std::fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        lock.metadata()
            .is_ok_and(|held| held.dev() == current.dev() && held.ino() == current.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = lock;
        current.is_file()
    }
}

/// 置き場のフォルダが無ければ 0700 で作る。
fn create_dir(path: &Path) -> Result<(), RootError> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => private_dir()
            .recursive(true)
            .create(path)
            .map_err(|error| unusable(format!("cannot create it: {error}"))),
        _ => Ok(()),
    }
}

/// 置き場として使えるフォルダか。
fn check_dir(path: &Path) -> Result<(), RootError> {
    let meta = std::fs::symlink_metadata(path).map_err(unusable)?;
    if !meta.file_type().is_dir() {
        return Err(unusable("it is not a folder (or is a symbolic link)"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: `geteuid` は引数も失敗も無い。
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err(unusable("it is owned by another user"));
        }
        if meta.mode() & 0o777 != 0o700 {
            return Err(unusable(format!(
                "its permissions are {:04o}, not 0700",
                meta.mode() & 0o777
            )));
        }
    }
    Ok(())
}
