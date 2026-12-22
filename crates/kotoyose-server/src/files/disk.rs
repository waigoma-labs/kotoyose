//! 受け取りフォルダのファイル操作。
//!
//! ```text
//! <root>/                 0700、自分の uid、symlink でない (でなければ使わずに断る)
//!   .lock                 使っている Host が flock で持つ
//!   <file-id>.part        受け取り中 (0600)
//!   <file-id>/<name>      受け取り終えたもの (0700 / 0600)
//! ```
//!
//! 作るものはすべて「無いときだけ」作り、開くときは symlink を辿らない。消すのは名前が file-id の形のものだけなので、
//! `KOTOYOSE_INBOX_DIR` を誤ってもほかのデータは消えない。

use std::{
    fs::{DirBuilder, File, OpenOptions},
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

const LOCK_FILE: &str = ".lock";
const PART_SUFFIX: &str = ".part";

/// 置き場を使えない理由。
#[derive(Debug)]
pub(super) enum RootError {
    /// 別の Host が使っている。
    Busy,
    Unusable(String),
}

/// ロックを持って開いた置き場。落とすとロックが外れる。
pub(super) struct Root {
    path: PathBuf,
    _lock: File,
}

impl Root {
    /// `base` を確かめ (無ければ 0700 で作り)、ロックを取る。
    pub(super) fn open(base: &Path) -> Result<Self, RootError> {
        let unusable = |error: io::Error| RootError::Unusable(error.to_string());
        // 末尾の `/` があると symlink の先を調べてしまうので、要素に分けて組み直す。
        let base: PathBuf = std::path::absolute(base)
            .map_err(unusable)?
            .components()
            .collect();
        check_dir(&base)?;
        // agent へ渡すパスと隔離実行の mount が食い違わないよう、親の symlink は解決しておく。
        #[cfg(unix)]
        let base = base.canonicalize().map_err(unusable)?;
        let lock = no_follow(OpenOptions::new().read(true).write(true).create(true))
            .open(base.join(LOCK_FILE))
            .map_err(unusable)?;
        match lock.try_lock() {
            Ok(()) => Ok(Self {
                path: base,
                _lock: lock,
            }),
            Err(std::fs::TryLockError::WouldBlock) => Err(RootError::Busy),
            Err(std::fs::TryLockError::Error(error)) => Err(unusable(error)),
        }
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

    /// 開いた後に置き場が消されたり差し替えられたりしていないか。
    pub(super) fn is_intact(&self) -> bool {
        is_real_dir(&self.path) && std::fs::symlink_metadata(self.path.join(LOCK_FILE)).is_ok()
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
        self.open_part(id)?.sync_all()?;
        let folder = self.path.join(id);
        private_dir().create(&folder)?;
        let target = folder.join(name);
        if let Err(error) = std::fs::rename(self.part(id), &target) {
            let _ = std::fs::remove_dir(&folder);
            return Err(error);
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
        // `remove_dir_all` は symlink を辿らず、symlink そのものを消す。
        ignore_missing(std::fs::remove_dir_all(self.path.join(id)))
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

/// 置き場として使えるフォルダか。無ければ作る。
fn check_dir(path: &Path) -> Result<(), RootError> {
    let unusable = |reason: String| RootError::Unusable(reason);
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            private_dir()
                .recursive(true)
                .create(path)
                .map_err(|error| unusable(format!("cannot create it: {error}")))?;
            std::fs::symlink_metadata(path).map_err(|error| unusable(error.to_string()))?
        }
        Err(error) => return Err(unusable(error.to_string())),
    };
    if !meta.file_type().is_dir() {
        return Err(unusable(
            "it is not a folder (or is a symbolic link)".into(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: `geteuid` は引数も失敗も無い。
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err(unusable("it is owned by another user".into()));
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
