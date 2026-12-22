//! 渡さない場所の判定。ホームと状態の場所は一時フォルダに作る。
use super::Protected;
use std::path::PathBuf;

/// ファイルを作り、実パスを返す。
fn file(root: &std::path::Path, relative: &str) -> PathBuf {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "x").unwrap();
    path.canonicalize().unwrap()
}

#[test]
fn credentials_state_and_inbox_are_protected_and_ordinary_files_are_not() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let protected = Protected::with(
        std::slice::from_ref(&home),
        vec![dir.path().join("state"), dir.path().join("inbox")],
    );
    for relative in [
        ".ssh/id_ed25519",
        ".aws/credentials",
        ".config/gcloud/key.json",
        ".netrc",
        ".claude.json",
        ".claude/.credentials.json",
        ".claude/settings.json",
        ".codex/auth.json",
        ".codex/config.toml",
        ".gemini/oauth.json",
        ".local/share/kotoyose/data.db",
        ".local/share/kotoyose-child/key.pem",
        ".local/share/kotoyose-files/a/x",
        "AppData/Local/kotoyose-child/key.pem",
        "AppData/Local/kotoyose-files/x",
        "AppData/Roaming/gcloud/x",
    ] {
        assert!(protected.contains(&file(&home, relative)), "{relative}");
    }
    for relative in ["state/key.pem", "inbox/id/report.txt"] {
        assert!(
            protected.contains(&file(dir.path(), relative)),
            "{relative}"
        );
    }
    // 名前が似ているだけの場所、workspace の中の `.claude`、CLI の skill は渡す。
    for relative in [
        "work/a.txt",
        "work/.claude/settings.json",
        "work/.ssh-notes.md",
        ".claude/skills/a/SKILL.md",
        ".codex/skills/a/SKILL.md",
        ".sshx/a",
        ".local/share/kotoyose-notes/a",
    ] {
        assert!(!protected.contains(&file(&home, relative)), "{relative}");
    }
}

#[cfg(unix)]
#[test]
fn a_protected_place_that_is_a_link_also_protects_its_target() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let key = file(dir.path(), "vault/id");
    std::os::unix::fs::symlink(dir.path().join("vault"), home.join(".ssh")).unwrap();
    let protected = Protected::with(std::slice::from_ref(&home), Vec::new());
    assert!(protected.contains(&key));
}

#[cfg(windows)]
#[test]
fn a_name_with_an_alternate_stream_is_protected() {
    let protected = Protected::with(&[], Vec::new());
    assert!(protected.contains(std::path::Path::new(r"\\?\C:\work\a.txt:hidden")));
    assert!(!protected.contains(std::path::Path::new(r"\\?\C:\work\a.txt")));
}
