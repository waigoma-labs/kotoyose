//! 試験が起動するスクリプトの作成。

use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

/// `path` へ実行できるスクリプトを書く (既にあれば置き換える)。
///
/// 試験のプロセス自身は書き込みの fd を持たない。持つと、並行する別の試験の fork が
/// その fd を exec まで引き継ぎ、直後の起動が ETXTBSY になる。
pub(crate) fn write_script(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", r#"cat > "$1" && chmod 700 "$1""#, "sh"])
        .arg(path.as_ref())
        .stdin(Stdio::piped())
        .spawn()
        .expect("start the script writer");
    // stdin を閉じないと cat が終わらないので、この文で drop する。
    writer
        .stdin
        .take()
        .expect("script writer stdin")
        .write_all(contents.as_ref())
        .expect("send the script");
    assert!(writer.wait().expect("wait for the script writer").success());
}
