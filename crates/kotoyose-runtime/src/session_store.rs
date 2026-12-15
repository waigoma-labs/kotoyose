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

/// 会話の置き場を owner ごとまとめて消す。無ければ何もしない。
/// 会話ディレクトリ自体が symlink なら、リンクだけを外して先は触らない。
pub fn remove(base: &Path, conversation_id: &str) -> Result<(), RuntimeError> {
    if !valid_component(conversation_id) {
        return Err(invalid());
    }
    let path = base.join(conversation_id);
    let result = match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => Err(error),
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            std::fs::remove_dir_all(&path)
        }
        Ok(_) => std::fs::remove_file(&path),
    };
    Ok(result?)
}

/// 分岐元の Claude セッション (`projects/*/<id>.jsonl` と同名のディレクトリ) を、
/// 分岐元の会話の置き場 (呼び出し側が許可した 1 つ) から `dest` へ複製する。分岐元の置き場そのものは公開しない。
/// どちらの置き場もモデルが書けるため、symlink と通常でないファイルは辿らず無視し、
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
    let file = format!("{session_id}.jsonl");
    let mut found = false;
    // 分岐が許可された 1 つの会話・owner の置き場だけを見る。他の置き場は走査しない。
    let owner = base.join(source_conversation_id).join(source_owner_id);
    let projects = owner.join("projects");
    if owner == dest
        || !real_dir(&base.join(source_conversation_id))
        || !real_dir(&owner)
        || !real_dir(&projects)
    {
        return Ok(false);
    }
    for project in read_dirs(&projects) {
        let source = project.join(&file);
        if !std::fs::symlink_metadata(&source).is_ok_and(|m| m.is_file()) {
            continue;
        }
        let Some(name) = project.file_name() else {
            continue;
        };
        let target = dest.join("projects").join(name);
        if !ensure_dir(&target)? {
            continue;
        }
        copy_new(&source, &target.join(&file))?;
        let extra = project.join(session_id);
        if real_dir(&extra) {
            copy_tree(&extra, &target.join(session_id))?;
        }
        found = true;
    }
    Ok(found)
}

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
fn copy_new(from: &Path, to: &Path) -> Result<(), RuntimeError> {
    let mut source = std::fs::File::open(from)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(to) {
        Ok(mut target) => {
            std::io::copy(&mut source, &mut target)?;
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn read_dirs(path: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

/// 通常のファイルとディレクトリだけを複製する。symlink とそれ以外は無視する。
fn copy_tree(from: &Path, to: &Path) -> Result<(), RuntimeError> {
    if !ensure_dir(to)? {
        return Ok(());
    }
    for entry in std::fs::read_dir(from)?.flatten() {
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            copy_new(&entry.path(), &target)?;
        }
    }
    Ok(())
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
            assert!(remove(base.path(), bad).is_err(), "{bad:?}");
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
    fn remove_deletes_every_owner_and_ignores_missing() {
        let base = tempfile::tempdir().unwrap();
        config_dir(base.path(), "conv", "a").unwrap();
        config_dir(base.path(), "conv", "b").unwrap();
        remove(base.path(), "conv").unwrap();
        assert!(!base.path().join("conv").exists());
        remove(base.path(), "conv").unwrap();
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
        symlink(outside.path(), base.path().join("conv")).unwrap();
        remove(base.path(), "conv").unwrap();
        assert!(!base.path().join("conv").exists());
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
}
