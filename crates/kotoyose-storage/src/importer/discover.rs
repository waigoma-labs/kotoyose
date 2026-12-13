//! 各ツールのセッションファイルの探索・解析・秘匿を Host と child で共有する。
use super::ImportedTurn;
use crate::error::{Result, StorageError};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

/// 取り込み対象のツールと、ホーム直下の既定フォルダ。
pub const SOURCES: &[(&str, &str)] = &[
    ("claude", ".claude/projects"),
    ("codex", ".codex/sessions"),
    ("cursor", ".cursor/chats"),
    ("grok", ".grok/sessions"),
];
/// child の走査上限。
pub const CHILD_VISITED_LIMIT: usize = 20_000;
/// Host は自分のホーム全体を見るので、child より大きい上限を使う。
pub const HOST_VISITED_LIMIT: usize = 100_000;

/// 新しい順 (更新時刻 → パス) に最大 `max` 件のセッションファイルを返す。
/// root が無ければ空。root 自身かその祖先が symlink なら拒否し、
/// 走査したエントリが `visited_limit` を超えたらエラーにする。
pub fn discover(
    root: &Path,
    source: &str,
    stop: &AtomicBool,
    max: usize,
    visited_limit: usize,
) -> Result<Vec<PathBuf>> {
    if !root.exists() {
        return Ok(vec![]);
    }
    for ancestor in root.ancestors() {
        if std::fs::symlink_metadata(ancestor)?
            .file_type()
            .is_symlink()
        {
            return Err(StorageError::Invalid("symlinked session root refused"));
        }
    }
    let mut stack = vec![root.to_owned()];
    let mut files = Vec::new();
    let mut visited = 0;
    while let Some(directory) = stack.pop() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        for entry in std::fs::read_dir(directory)? {
            visited += 1;
            if visited > visited_limit {
                return Err(StorageError::Invalid("session directory limit exceeded"));
            }
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let matches = match source {
                    "cursor" => name == "store.db",
                    "grok" => name == "chat_history.jsonl",
                    "codex" => name.ends_with(".jsonl") || name.ends_with(".jsonl.zst"),
                    _ => name.ends_with(".jsonl"),
                };
                if matches {
                    files.push(entry.path());
                }
            }
        }
    }
    files.sort_by_cached_key(|p| {
        (
            std::cmp::Reverse(std::fs::metadata(p).and_then(|m| m.modified()).ok()),
            p.clone(),
        )
    });
    files.truncate(max);
    Ok(files)
}

/// ツール名に対応するパーサーでファイルを読む。
pub fn parse(source: &str, path: &Path) -> Result<Vec<ImportedTurn>> {
    match source {
        "claude" => super::parse_claude(path),
        "codex" => super::parse_codex(path),
        "cursor" => super::parse_cursor(path),
        "grok" => super::parse_grok(path),
        _ => Err(StorageError::Invalid("unsupported source kind")),
    }
}

/// JSON 内のすべての文字列から認証情報を伏せる。
pub fn redact_value(value: &mut Value) {
    match value {
        Value::String(text) => *text = super::redact(text),
        Value::Array(values) => values.iter_mut().for_each(redact_value),
        Value::Object(values) => values.values_mut().for_each(redact_value),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path, seconds: u64) {
        let file = std::fs::File::create(path).unwrap();
        file.set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds)),
        )
        .unwrap();
    }

    #[test]
    fn newest_files_are_selected_before_limit() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        for (name, seconds) in [("a.jsonl", 1), ("z.jsonl", 3), ("m.jsonl", 2)] {
            touch(&root.join(name), seconds);
        }
        let stop = AtomicBool::new(false);
        let selected = discover(root, "claude", &stop, 2, CHILD_VISITED_LIMIT).unwrap();
        assert_eq!(selected, vec![root.join("z.jsonl"), root.join("m.jsonl")]);
    }

    #[test]
    fn visited_limit_is_a_parameter_so_the_host_can_scan_more() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        for index in 0..30 {
            touch(&root.join(format!("{index}.jsonl")), index);
        }
        let stop = AtomicBool::new(false);
        assert!(discover(root, "claude", &stop, 100, 20).is_err());
        assert_eq!(discover(root, "claude", &stop, 100, 30).unwrap().len(), 30);
        const { assert!(HOST_VISITED_LIMIT > CHILD_VISITED_LIMIT) };
    }

    #[test]
    fn symlinked_root_is_refused_and_missing_root_is_empty() {
        let directory = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(false);
        let missing = directory.path().join("missing");
        assert!(
            discover(&missing, "claude", &stop, 1, 10)
                .unwrap()
                .is_empty()
        );
        #[cfg(unix)]
        {
            let real = directory.path().join("real");
            std::fs::create_dir(&real).unwrap();
            let link = directory.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(discover(&link, "claude", &stop, 1, 10).is_err());
        }
    }
}
