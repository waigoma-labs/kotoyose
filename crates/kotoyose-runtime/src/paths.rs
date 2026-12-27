//! パスの表記。
use std::path::{Path, PathBuf};

/// Windows の `\\?\C:\...` は、`cmd.exe` などが cwd にできない。ドライブ文字の形のときだけ接頭辞を外す。
fn simplified_windows(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
        {
            return PathBuf::from(rest);
        }
        // `\\?\UNC\server\share\...` は `\\server\share\...` の形にする (起動に使えるのはこの形)。
        if let Some(unc) = rest.strip_prefix(r"UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
    }
    path.to_owned()
}

/// 実パス (`canonicalize` の結果) を、CLI や画面に渡せる形にする。Windows 以外では何もしない。
pub fn simplified(path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        simplified_windows(&path)
    } else {
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_windows_prefixes_are_dropped_only_for_drive_and_unc_paths() {
        for (input, expected) in [
            (r"\\?\C:\work\sub", r"C:\work\sub"),
            (r"\\?\d:\x", r"d:\x"),
            (r"\\?\UNC\server\share", r"\\server\share"),
            (r"\\?\GLOBALROOT\x", r"\\?\GLOBALROOT\x"),
            (r"C:\work", r"C:\work"),
            (r"\\?\C:", r"\\?\C:"),
        ] {
            assert_eq!(
                simplified_windows(Path::new(input)),
                Path::new(expected),
                "{input}"
            );
        }
    }
}
