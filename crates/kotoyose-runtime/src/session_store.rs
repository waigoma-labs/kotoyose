//! 隔離した Claude Code の会話ごとの設定ディレクトリ。
//! 隔離実行は `/home` が tmpfs のため、認証ディレクトリを持たない接続ではセッションが turn ごとに消える。
//! 会話ごとに永続ディレクトリを用意して `CLAUDE_CONFIG_DIR` に渡し、`--resume` を効かせる。
use crate::RuntimeError;
use std::path::{Path, PathBuf};

/// 保存先 `<base>/<conversation>/<owner>` の各要素に使える文字。パスの区切りや `.` は含めない。
fn valid_component(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn invalid() -> RuntimeError {
    RuntimeError::IsolationError("invalid session store id".into())
}

/// symlink でない実在のディレクトリか。
fn real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
}

/// 会話の置き場 `<base>/<conversation>/<owner>` を作り (0700)、そのパスを返す。id が不正なら作らずに失敗する。
/// 中の `projects/` だけが sandbox に公開される (transcript の置き場)。
/// sandbox 内のモデルは `projects/` の中身を書き換えられるため、symlink は信用しない。
pub fn config_dir(
    base: &Path,
    conversation_id: &str,
    owner_id: &str,
) -> Result<PathBuf, RuntimeError> {
    if !valid_component(conversation_id) || !valid_component(owner_id) {
        return Err(invalid());
    }
    let path = base.join(conversation_id).join(owner_id);
    create_private(&path.join("projects"))?;
    if !real_dir(&path) || !real_dir(&path.join("projects")) {
        return Err(RuntimeError::IsolationError(
            "session directory is not a plain directory".into(),
        ));
    }
    Ok(path)
}

/// sandbox に公開する transcript の置き場。
pub fn projects_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("projects")
}

/// 作る階層は所有者だけが入れる (0700)。
fn create_private(path: &Path) -> Result<(), RuntimeError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(path)?;
    Ok(())
}

/// 会話の置き場のうち、その owner の分だけを消す。無ければ何もしない。他の owner の置き場は残し、
/// 空になった会話のディレクトリは片付ける。owner のディレクトリ自体が symlink なら、リンクだけを外して先は触らない。
pub fn remove(base: &Path, conversation_id: &str, owner_id: &str) -> Result<(), RuntimeError> {
    if !valid_component(conversation_id) || !valid_component(owner_id) {
        return Err(invalid());
    }
    let conversation = base.join(conversation_id);
    let path = conversation.join(owner_id);
    let result = match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => Err(error),
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            std::fs::remove_dir_all(&path)
        }
        Ok(_) => std::fs::remove_file(&path),
    };
    result?;
    // 他の owner が残っていれば失敗するので、そのままにする。
    let _ = std::fs::remove_dir(&conversation);
    Ok(())
}

/// 会話キーの置き場を、全 owner の分まとめて消す (会話の削除は owner を問わずキー単位のため)。
/// 無ければ何もしない。symlink は辿らず、会話・owner のディレクトリが symlink ならリンクだけを外す。
pub fn remove_conversation(base: &Path, conversation_id: &str) -> Result<(), RuntimeError> {
    if !valid_component(conversation_id) {
        return Err(invalid());
    }
    let path = base.join(conversation_id);
    let result = match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => Err(error),
        // remove_dir_all は中の symlink を辿らずにリンクだけを消す。
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            std::fs::remove_dir_all(&path)
        }
        Ok(_) => std::fs::remove_file(&path),
    };
    Ok(result?)
}

/// 走査の深さと件数の上限。これを超える置き場は異常とみなす。
const MAX_DEPTH: usize = 16;
const MAX_ENTRIES: usize = 10_000;

/// 会話の `projects/` が、通常ファイルの合計で `limit` バイトを超えているか。
/// 置き場はモデルが書けるため、fd 基準 (`O_NOFOLLOW`) で数え、symlink や特殊ファイルは辿らず 1 件と数える。
/// 失敗側に倒す: 置き場が無ければ false、それ以外の読み取り失敗・深さと件数の超過は true (新しいセッションで始める)。
pub fn projects_exceed(config_dir: &Path, limit: u64) -> bool {
    #[cfg(unix)]
    {
        use fdwalk::{Dir, Kind};
        fn walk(dir: &Dir, depth: usize, total: &mut u64, entries: &mut usize, limit: u64) -> bool {
            if depth > MAX_DEPTH {
                return true;
            }
            let Ok(list) = dir.entries() else {
                return true;
            };
            for (name, kind) in list {
                *entries += 1;
                if *entries > MAX_ENTRIES {
                    return true;
                }
                match kind {
                    Kind::File => match dir.len(&name) {
                        Ok(len) => *total += len,
                        Err(_) => return true,
                    },
                    Kind::Dir => match dir.child_dir(&name) {
                        Ok(child) => {
                            if walk(&child, depth + 1, total, entries, limit) {
                                return true;
                            }
                        }
                        Err(_) => return true,
                    },
                    Kind::Other => {}
                }
                if *total > limit {
                    return true;
                }
            }
            false
        }
        match Dir::open(&projects_dir(config_dir)) {
            Ok(root) => walk(&root, 0, &mut 0, &mut 0, limit),
            Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (config_dir, limit);
        false
    }
}

/// 分岐元の Claude セッション (`projects/*/<id>.jsonl` と同名のディレクトリ) を、
/// 分岐元の会話の置き場 (呼び出し側が許可した 1 つ) から `dest` へ複製する。分岐元の置き場そのものは公開しない。
/// 分岐元は別の会話の sandbox が並行して書き換え得るため、base から fd を開いて辿り、
/// 各階層を `openat(O_NOFOLLOW)` で開く (パスの検査と使用の間に symlink へ差し替えられても辿らない)。
/// 保存先へは既存のものを上書きせず新規作成 (`create_new`) だけで書く。
/// 保存済みのセッションが見つからなければ false (今まで通りの動作)。
pub fn copy_session(
    base: &Path,
    source_conversation_id: &str,
    source_owner_id: &str,
    session_id: &str,
    dest: &Path,
) -> Result<bool, RuntimeError> {
    if !valid_component(session_id)
        || !valid_component(source_conversation_id)
        || !valid_component(source_owner_id)
    {
        return Err(invalid());
    }
    if !real_dir(dest) || !real_dir(&dest.join("projects")) {
        return Err(RuntimeError::IsolationError(
            "session directory is not a plain directory".into(),
        ));
    }
    if base.join(source_conversation_id).join(source_owner_id) == dest {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        copy_from(
            base,
            [source_conversation_id, source_owner_id, "projects"],
            session_id,
            dest,
        )
    }
    #[cfg(not(unix))]
    {
        Ok(false)
    }
}

#[cfg(unix)]
fn copy_from(
    base: &Path,
    source: [&str; 3],
    session_id: &str,
    dest: &Path,
) -> Result<bool, RuntimeError> {
    use fdwalk::Dir;
    use std::ffi::OsStr;
    // 置き場が無い・差し替えられた (開けない) 場合は、複製せず従来どおりにする。
    let Ok(mut projects) = Dir::open(base) else {
        return Ok(false);
    };
    for part in source {
        projects = match projects.child_dir(OsStr::new(part)) {
            Ok(next) => next,
            Err(_) => return Ok(false),
        };
    }
    let file = format!("{session_id}.jsonl");
    let mut found = false;
    for entry in projects.entries().unwrap_or_default() {
        let (name, Kind::Dir) = (entry.0, entry.1) else {
            continue;
        };
        let Ok(project) = projects.child_dir(&name) else {
            continue;
        };
        let Ok(mut input) = project.file(OsStr::new(&file)) else {
            continue;
        };
        let target = dest.join("projects").join(&name);
        if !ensure_dir(&target)? {
            continue;
        }
        copy_stream(&mut input, &target.join(&file))?;
        if let Ok(extra) = project.child_dir(OsStr::new(session_id)) {
            copy_tree(&extra, &target.join(session_id))?;
        }
        found = true;
    }
    Ok(found)
}

#[cfg(unix)]
use fdwalk::Kind;

/// 実在のディレクトリを用意する。symlink など別のものが居座っていれば false。
fn ensure_dir(path: &Path) -> Result<bool, RuntimeError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(real_dir(path)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new().mode(0o700).create(path)?;
            }
            #[cfg(not(unix))]
            std::fs::create_dir(path)?;
            Ok(true)
        }
        Err(error) => Err(error.into()),
    }
}

/// 既存の保存先は上書きしない。`create_new` は symlink を辿らず、居座っていれば失敗する (その場合は何もしない)。
fn copy_stream(source: &mut std::fs::File, to: &Path) -> Result<(), RuntimeError> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(to) {
        Ok(mut target) => {
            std::io::copy(source, &mut target)?;
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// 通常のファイルとディレクトリだけを複製する。symlink とそれ以外は無視する (fd 経由で辿る)。
#[cfg(unix)]
fn copy_tree(from: &fdwalk::Dir, to: &Path) -> Result<(), RuntimeError> {
    if !ensure_dir(to)? {
        return Ok(());
    }
    for (name, kind) in from.entries()? {
        let target = to.join(&name);
        match kind {
            Kind::Dir => {
                if let Ok(child) = from.child_dir(&name) {
                    copy_tree(&child, &target)?;
                }
            }
            Kind::File => {
                if let Ok(mut file) = from.file(&name) {
                    copy_stream(&mut file, &target)?;
                }
            }
            Kind::Other => {}
        }
    }
    Ok(())
}

/// fd 基準の走査。各階層は `O_NOFOLLOW` で開き、symlink は開けない。
#[cfg(unix)]
mod fdwalk {
    use std::{
        ffi::{CString, OsStr, OsString},
        fs::File,
        io,
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::ffi::{OsStrExt, OsStringExt},
        },
        path::Path,
    };

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Kind {
        Dir,
        File,
        Other,
    }

    pub struct Dir(OwnedFd);

    fn cstr(name: &OsStr) -> io::Result<CString> {
        CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
    }

    fn owned(fd: libc::c_int) -> io::Result<OwnedFd> {
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: open/openat が返した新しい fd を、ここで唯一の所有者として包む。
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        }
    }

    const DIR_FLAGS: libc::c_int =
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

    impl Dir {
        /// 最後の要素が symlink なら開かない。
        pub fn open(path: &Path) -> io::Result<Self> {
            let path = cstr(path.as_os_str())?;
            // SAFETY: path は NUL 終端の有効な C 文字列。
            owned(unsafe { libc::open(path.as_ptr(), DIR_FLAGS) }).map(Self)
        }

        pub fn child_dir(&self, name: &OsStr) -> io::Result<Self> {
            let name = cstr(name)?;
            // SAFETY: self.0 は有効な fd で、name は NUL 終端の有効な C 文字列。
            owned(unsafe { libc::openat(self.0.as_raw_fd(), name.as_ptr(), DIR_FLAGS) }).map(Self)
        }

        /// symlink と通常でないファイルは開かない (開いた fd を fstat で確かめる)。
        pub fn file(&self, name: &OsStr) -> io::Result<File> {
            let name = cstr(name)?;
            let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
            // SAFETY: 上と同じ。
            let fd = owned(unsafe { libc::openat(self.0.as_raw_fd(), name.as_ptr(), flags) })?;
            let file = File::from(fd);
            if !file.metadata()?.is_file() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Ok(file)
        }

        /// 直下の要素と種別 (symlink は Other)。
        pub fn entries(&self) -> io::Result<Vec<(OsString, Kind)>> {
            // SAFETY: self.0 は有効な fd。dup した fd は fdopendir が所有し closedir で閉じる。
            let dup = unsafe { libc::dup(self.0.as_raw_fd()) };
            if dup < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: dup は有効な fd。
            let stream = unsafe { libc::fdopendir(dup) };
            if stream.is_null() {
                let error = io::Error::last_os_error();
                // SAFETY: fdopendir が失敗した fd は未所有なので閉じる。
                unsafe { libc::close(dup) };
                return Err(error);
            }
            let mut out = Vec::new();
            loop {
                // SAFETY: stream は fdopendir が返した有効な DIR。
                let entry = unsafe { libc::readdir(stream) };
                if entry.is_null() {
                    break;
                }
                // SAFETY: readdir が返した dirent の d_name は NUL 終端。
                let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
                let bytes = name.to_bytes();
                if bytes == b"." || bytes == b".." {
                    continue;
                }
                let name = OsString::from_vec(bytes.to_vec());
                let kind = self.kind(&name).unwrap_or(Kind::Other);
                out.push((name, kind));
            }
            // SAFETY: stream は有効で、ここで 1 回だけ閉じる。
            unsafe { libc::closedir(stream) };
            Ok(out)
        }

        /// 通常ファイルの大きさ (symlink は辿らない)。
        pub fn len(&self, name: &OsStr) -> io::Result<u64> {
            let name = cstr(name)?;
            let mut st = std::mem::MaybeUninit::<libc::stat>::zeroed();
            // SAFETY: fd と name は有効で、st は書き込み可能な領域。
            let rc = unsafe {
                libc::fstatat(
                    self.0.as_raw_fd(),
                    name.as_ptr(),
                    st.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: fstatat が成功したので初期化済み。
            Ok(u64::try_from(unsafe { st.assume_init() }.st_size).unwrap_or(0))
        }

        fn kind(&self, name: &OsStr) -> io::Result<Kind> {
            let name = cstr(name)?;
            let mut st = std::mem::MaybeUninit::<libc::stat>::zeroed();
            // SAFETY: fd と name は有効で、st は書き込み可能な領域。
            let rc = unsafe {
                libc::fstatat(
                    self.0.as_raw_fd(),
                    name.as_ptr(),
                    st.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: fstatat が成功したので初期化済み。
            let mode = unsafe { st.assume_init() }.st_mode & libc::S_IFMT;
            Ok(match mode {
                libc::S_IFDIR => Kind::Dir,
                libc::S_IFREG => Kind::File,
                _ => Kind::Other,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_ids_are_rejected_before_touching_the_disk() {
        let base = tempfile::tempdir().unwrap();
        for bad in ["", ".", "..", "a/b", "../x", "a b", "a.b", &"x".repeat(129)] {
            assert!(config_dir(base.path(), bad, "owner").is_err(), "{bad:?}");
            assert!(config_dir(base.path(), "conv", bad).is_err(), "{bad:?}");
            assert!(remove(base.path(), bad, "o").is_err(), "{bad:?}");
            assert!(remove(base.path(), "conv", bad).is_err(), "{bad:?}");
            assert!(
                copy_session(base.path(), "src", "o", bad, base.path()).is_err(),
                "{bad:?}"
            );
            assert!(copy_session(base.path(), bad, "o", "sid", base.path()).is_err());
            assert!(copy_session(base.path(), "src", bad, "sid", base.path()).is_err());
        }
        assert_eq!(std::fs::read_dir(base.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn config_dir_is_private_and_stable() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir().unwrap();
        let first = config_dir(base.path(), "conv", "owner").unwrap();
        assert_eq!(first, base.path().join("conv/owner"));
        assert_eq!(config_dir(base.path(), "conv", "owner").unwrap(), first);
        for dir in [&first, first.parent().unwrap()] {
            assert_eq!(
                std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }

    #[test]
    fn copy_session_clones_only_the_named_session() {
        let base = tempfile::tempdir().unwrap();
        let source = config_dir(base.path(), "src", "o").unwrap();
        let project = source.join("projects/-work");
        std::fs::create_dir_all(project.join("sid/subagents")).unwrap();
        std::fs::write(project.join("sid.jsonl"), "one").unwrap();
        std::fs::write(project.join("sid/subagents/a.jsonl"), "sub").unwrap();
        std::fs::write(project.join("other.jsonl"), "other").unwrap();
        let dest = config_dir(base.path(), "dst", "o").unwrap();
        assert!(copy_session(base.path(), "src", "o", "sid", &dest).unwrap());
        let copied = dest.join("projects/-work");
        assert_eq!(std::fs::read(copied.join("sid.jsonl")).unwrap(), b"one");
        assert_eq!(
            std::fs::read(copied.join("sid/subagents/a.jsonl")).unwrap(),
            b"sub"
        );
        assert!(!copied.join("other.jsonl").exists());
        assert!(!copy_session(base.path(), "src", "o", "missing", &dest).unwrap());
    }

    #[test]
    fn remove_deletes_only_the_given_owner_and_ignores_missing() {
        let base = tempfile::tempdir().unwrap();
        config_dir(base.path(), "conv", "a").unwrap();
        config_dir(base.path(), "conv", "b").unwrap();
        remove(base.path(), "conv", "a").unwrap();
        assert!(!base.path().join("conv/a").exists());
        // 別の owner の置き場は残る。最後の 1 つを消すと会話のディレクトリも消える。
        assert!(base.path().join("conv/b").exists());
        remove(base.path(), "conv", "b").unwrap();
        assert!(!base.path().join("conv").exists());
        remove(base.path(), "conv", "b").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_planted_in_the_source_are_never_followed() {
        use std::os::unix::fs::symlink;
        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.jsonl"), "secret").unwrap();
        std::fs::create_dir_all(outside.path().join("sid")).unwrap();
        std::fs::write(outside.path().join("sid/leak"), "leak").unwrap();
        // 1) session ファイル自体、2) 会話ごとの sid ディレクトリ、3) project ディレクトリ、4) projects 自体
        let a = config_dir(base.path(), "a", "o").unwrap();
        std::fs::create_dir_all(a.join("projects/p")).unwrap();
        symlink(
            outside.path().join("secret.jsonl"),
            a.join("projects/p/sid.jsonl"),
        )
        .unwrap();
        symlink(outside.path().join("sid"), a.join("projects/p/sid")).unwrap();
        let b = config_dir(base.path(), "b", "o").unwrap();
        std::fs::remove_dir(b.join("projects")).unwrap();
        symlink(outside.path(), b.join("projects")).unwrap();
        let c = config_dir(base.path(), "c", "o").unwrap();
        symlink(outside.path(), c.join("projects/q")).unwrap();
        let dest = config_dir(base.path(), "dst", "o").unwrap();
        for conversation in ["a", "b", "c"] {
            assert!(!copy_session(base.path(), conversation, "o", "sid", &dest).unwrap());
        }
        assert!(!dest.join("projects/p").exists());
        assert!(!dest.join("projects/q").exists());
        assert_eq!(std::fs::read_dir(dest.join("projects")).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_in_the_destination_are_not_written_through() {
        use std::os::unix::fs::symlink;
        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let source = config_dir(base.path(), "src", "o").unwrap();
        std::fs::create_dir_all(source.join("projects/p/sid")).unwrap();
        std::fs::write(source.join("projects/p/sid.jsonl"), "new").unwrap();
        std::fs::write(source.join("projects/p/sid/a"), "a").unwrap();
        // 保存先に事前に置かれた symlink (ファイル・ディレクトリ・project)
        let dest = config_dir(base.path(), "dst", "o").unwrap();
        std::fs::create_dir_all(dest.join("projects/p")).unwrap();
        std::fs::write(outside.path().join("victim"), "keep").unwrap();
        symlink(
            outside.path().join("victim"),
            dest.join("projects/p/sid.jsonl"),
        )
        .unwrap();
        symlink(outside.path(), dest.join("projects/p/sid")).unwrap();
        let _ = copy_session(base.path(), "src", "o", "sid", &dest);
        assert_eq!(
            std::fs::read(outside.path().join("victim")).unwrap(),
            b"keep"
        );
        assert!(!outside.path().join("a").exists());
        let dest2 = config_dir(base.path(), "dst2", "o").unwrap();
        symlink(outside.path(), dest2.join("projects/p")).unwrap();
        let _ = copy_session(base.path(), "src", "o", "sid", &dest2);
        assert!(!outside.path().join("sid.jsonl").exists());
    }

    #[cfg(unix)]
    #[test]
    fn remove_unlinks_a_symlinked_conversation_without_touching_its_target() {
        use std::os::unix::fs::symlink;
        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("keep"), "x").unwrap();
        std::fs::create_dir(base.path().join("conv")).unwrap();
        symlink(outside.path(), base.path().join("conv/o")).unwrap();
        remove(base.path(), "conv", "o").unwrap();
        assert!(!base.path().join("conv/o").exists());
        assert!(outside.path().join("keep").exists());
    }

    #[test]
    fn config_dir_has_a_projects_directory_and_refuses_a_symlinked_one() {
        let base = tempfile::tempdir().unwrap();
        let dir = config_dir(base.path(), "conv", "o").unwrap();
        assert!(dir.join("projects").is_dir());
        #[cfg(unix)]
        {
            std::fs::remove_dir(dir.join("projects")).unwrap();
            std::os::unix::fs::symlink("/", dir.join("projects")).unwrap();
            assert!(config_dir(base.path(), "conv", "o").is_err());
        }
    }

    #[test]
    fn only_the_authorized_source_is_read() {
        let base = tempfile::tempdir().unwrap();
        // 同じ session id を、別の owner・別の会話が持っている。
        for (conversation, owner) in [("src", "other"), ("elsewhere", "o")] {
            let dir = config_dir(base.path(), conversation, owner).unwrap();
            std::fs::create_dir_all(dir.join("projects/p")).unwrap();
            std::fs::write(dir.join("projects/p/sid.jsonl"), "private").unwrap();
        }
        let dest = config_dir(base.path(), "dst", "o").unwrap();
        assert!(!copy_session(base.path(), "src", "o", "sid", &dest).unwrap());
        assert_eq!(std::fs::read_dir(dest.join("projects")).unwrap().count(), 0);
        // 許可された置き場にあるものだけが複製される。
        assert!(copy_session(base.path(), "src", "other", "sid", &dest).unwrap());
    }

    #[test]
    fn size_cap_counts_regular_files_and_stops_early() {
        let base = tempfile::tempdir().unwrap();
        let dir = config_dir(base.path(), "conv", "o").unwrap();
        std::fs::create_dir_all(dir.join("projects/p")).unwrap();
        std::fs::write(dir.join("projects/p/a"), vec![0u8; 600]).unwrap();
        std::fs::write(dir.join("projects/b"), vec![0u8; 600]).unwrap();
        assert!(!projects_exceed(&dir, 1200));
        assert!(projects_exceed(&dir, 1199));
        assert!(!projects_exceed(&base.path().join("missing"), 0));
    }

    #[cfg(unix)]
    #[test]
    fn fd_walk_refuses_swapped_in_symlinks() {
        use fdwalk::Dir;
        use std::{ffi::OsStr, os::unix::fs::symlink};
        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "s").unwrap();
        std::fs::create_dir_all(base.path().join("p")).unwrap();
        std::fs::write(base.path().join("p/f"), "ok").unwrap();
        let root = Dir::open(base.path()).unwrap();
        // 一覧した後に、ディレクトリとファイルが symlink へ差し替えられても辿らない。
        std::fs::remove_dir_all(base.path().join("p")).unwrap();
        symlink(outside.path(), base.path().join("p")).unwrap();
        assert!(root.child_dir(OsStr::new("p")).is_err());
        std::fs::write(base.path().join("real"), "x").unwrap();
        let listed = root.entries().unwrap();
        assert!(
            listed
                .iter()
                .any(|(n, k)| n == "real" && *k == fdwalk::Kind::File)
        );
        std::fs::remove_file(base.path().join("real")).unwrap();
        symlink(outside.path().join("secret"), base.path().join("real")).unwrap();
        assert!(root.file(OsStr::new("real")).is_err());
        assert!(Dir::open(&base.path().join("p")).is_err());
        // 開いた fd は、パスが差し替えられた後も元のディレクトリを指す。
        std::fs::create_dir(base.path().join("q")).unwrap();
        let held = root.child_dir(OsStr::new("q")).unwrap();
        std::fs::remove_dir(base.path().join("q")).unwrap();
        symlink(outside.path(), base.path().join("q")).unwrap();
        assert!(held.entries().unwrap().is_empty());
    }

    #[test]
    fn remove_conversation_removes_every_owner_without_following_symlinks() {
        let base = tempfile::tempdir().unwrap();
        config_dir(base.path(), "conv", "a").unwrap();
        config_dir(base.path(), "conv", "b").unwrap();
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("keep"), "x").unwrap();
            std::os::unix::fs::symlink(outside.path(), base.path().join("conv/c")).unwrap();
            std::os::unix::fs::symlink(outside.path(), base.path().join("link")).unwrap();
            remove_conversation(base.path(), "link").unwrap();
            assert!(base.path().join("link").symlink_metadata().is_err());
            remove_conversation(base.path(), "conv").unwrap();
            assert!(outside.path().join("keep").exists());
        }
        #[cfg(not(unix))]
        remove_conversation(base.path(), "conv").unwrap();
        assert!(!base.path().join("conv").exists());
        remove_conversation(base.path(), "conv").unwrap();
        assert!(remove_conversation(base.path(), "../x").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn size_check_fails_closed() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir().unwrap();
        // 通常の小さな置き場は上限内。
        let dir = config_dir(base.path(), "ok", "o").unwrap();
        std::fs::create_dir_all(dir.join("projects/p")).unwrap();
        std::fs::write(dir.join("projects/p/s.jsonl"), "x").unwrap();
        assert!(!projects_exceed(&dir, 1 << 20));
        // 読めない子ディレクトリ。
        let locked = config_dir(base.path(), "locked", "o").unwrap();
        std::fs::create_dir_all(locked.join("projects/p")).unwrap();
        std::fs::set_permissions(
            locked.join("projects/p"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        let readable = std::fs::read_dir(locked.join("projects/p")).is_ok();
        if !readable {
            assert!(projects_exceed(&locked, 1 << 20));
        }
        std::fs::set_permissions(
            locked.join("projects/p"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        // 深すぎる入れ子。
        let deep = config_dir(base.path(), "deep", "o").unwrap();
        let mut path = deep.join("projects");
        for _ in 0..=MAX_DEPTH + 1 {
            path.push("d");
        }
        std::fs::create_dir_all(&path).unwrap();
        assert!(projects_exceed(&deep, 1 << 20));
        // 件数が多すぎる。
        let many = config_dir(base.path(), "many", "o").unwrap();
        for n in 0..=MAX_ENTRIES {
            std::fs::File::create(many.join(format!("projects/{n}"))).unwrap();
        }
        assert!(projects_exceed(&many, u64::MAX));
        // symlink は辿らず数える対象にも大きさを足さない。
        let linked = config_dir(base.path(), "linked", "o").unwrap();
        std::os::unix::fs::symlink(base.path(), linked.join("projects/loop")).unwrap();
        assert!(!projects_exceed(&linked, 1 << 20));
    }
}
