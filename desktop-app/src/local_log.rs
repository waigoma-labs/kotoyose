//! 状態フォルダの `logs/desktop.log` への小さな記録。GUI サブシステムの exe は標準エラー出力が誰にも見えないので、
//! `panic` と、窓の読み込みの失敗をここへ残す。秘密は書かない (URL の origin とエラーの種類だけ)。

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// これを超えたら、次の書き込みで古い方を `.old` に移す。
const MAX_BYTES: u64 = 256 * 1024;

pub fn path(home: &Path) -> PathBuf {
    home.join("logs").join("desktop.log")
}

/// 1 行追記する。書けなくても何もしない (記録のために本体を止めない)。
pub fn record(home: &Path, line: &str) {
    let path = path(home);
    if let Some(parent) = path.parent()
        && fs::create_dir_all(parent).is_err()
    {
        return;
    }
    if fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_BYTES) {
        let _ = fs::rename(&path, path.with_extension("log.old"));
    }
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let line = line.replace(['\r', '\n'], " ");
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{seconds} {line}");
    }
}

/// `panic` の内容を記録する (標準のメッセージも続けて出す)。
#[cfg(windows)]
pub fn install_panic_hook(home: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        record(&home, &format!("panic: {info}"));
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_lines_and_keeps_each_on_one_line() {
        let home = tempfile::tempdir().unwrap();
        record(home.path(), "first");
        record(home.path(), "second\nthird");
        let text = fs::read_to_string(path(home.path())).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" first"));
        assert!(lines[1].ends_with(" second third"));
    }

    #[test]
    fn rotates_when_the_file_is_large() {
        let home = tempfile::tempdir().unwrap();
        let log = path(home.path());
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, vec![b'x'; (MAX_BYTES + 1) as usize]).unwrap();
        record(home.path(), "fresh");
        assert!(log.with_extension("log.old").exists());
        assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 1);
    }

    #[test]
    fn an_unwritable_location_is_ignored() {
        let home = tempfile::tempdir().unwrap();
        // `logs` の場所にファイルがあるとフォルダを作れない。
        fs::write(home.path().join("logs"), b"file").unwrap();
        record(home.path(), "ignored");
    }
}
