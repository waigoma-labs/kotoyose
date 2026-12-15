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

/// 会話の設定ディレクトリを作り (0700)、そのパスを返す。id が不正なら作らずに失敗する。
pub fn config_dir(
    base: &Path,
    conversation_id: &str,
    owner_id: &str,
) -> Result<PathBuf, RuntimeError> {
    if !valid_component(conversation_id) || !valid_component(owner_id) {
        return Err(invalid());
    }
    let path = base.join(conversation_id).join(owner_id);
    create_private(&path)?;
    Ok(path)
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

/// 会話の設定ディレクトリを owner ごとまとめて消す。無ければ何もしない。
pub fn remove(base: &Path, conversation_id: &str) -> Result<(), RuntimeError> {
    if !valid_component(conversation_id) {
        return Err(invalid());
    }
    match std::fs::remove_dir_all(base.join(conversation_id)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// 分岐元の Claude セッション (`projects/*/<id>.jsonl` と同名のディレクトリ) を、
/// 他の会話の保存先から `dest` へ複製する。分岐元の保存先そのものは公開しない。
/// 保存済みのセッションが見つからなければ false (今まで通りの動作)。
pub fn copy_session(base: &Path, session_id: &str, dest: &Path) -> Result<bool, RuntimeError> {
    if !valid_component(session_id) {
        return Err(invalid());
    }
    let file = format!("{session_id}.jsonl");
    let mut found = false;
    for conversation in read_dirs(base) {
        for owner in read_dirs(&conversation) {
            if owner == dest {
                continue;
            }
            for project in read_dirs(&owner.join("projects")) {
                let source = project.join(&file);
                let Ok(meta) = std::fs::symlink_metadata(&source) else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                let Some(name) = project.file_name() else {
                    continue;
                };
                let target = dest.join("projects").join(name);
                create_private(&target)?;
                std::fs::copy(&source, target.join(&file))?;
                let extra = project.join(session_id);
                if std::fs::symlink_metadata(&extra).is_ok_and(|m| m.is_dir()) {
                    copy_tree(&extra, &target.join(session_id))?;
                }
                found = true;
            }
        }
    }
    Ok(found)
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

/// symlink と通常ファイル・ディレクトリ以外は複製しない。
fn copy_tree(from: &Path, to: &Path) -> Result<(), RuntimeError> {
    create_private(to)?;
    for entry in std::fs::read_dir(from)?.flatten() {
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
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
                copy_session(base.path(), bad, base.path()).is_err(),
                "{bad:?}"
            );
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
        assert!(copy_session(base.path(), "sid", &dest).unwrap());
        let copied = dest.join("projects/-work");
        assert_eq!(std::fs::read(copied.join("sid.jsonl")).unwrap(), b"one");
        assert_eq!(
            std::fs::read(copied.join("sid/subagents/a.jsonl")).unwrap(),
            b"sub"
        );
        assert!(!copied.join("other.jsonl").exists());
        assert!(!copy_session(base.path(), "missing", &dest).unwrap());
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
}
