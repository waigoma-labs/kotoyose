//! 固定の場所に置く起動 exe (`KotoyoseDesktop.exe`) と、版ごとのフォルダにある本体との対応。
//!
//! 本体は `<install root>\<版のフォルダ>\bin\kotoyose-desktop.exe` で、更新のたびに場所が変わる。ピン留めと
//! Start メニューと自動起動は install root 直下の起動 exe を指し、起動 exe がインストーラーの記録
//! (`InstalledBuildDirectory`) から今の版を開く。
//!
//! 起動 exe (`launcher_main.rs`) もこのファイルを取り込むので、標準ライブラリだけを使う。

use std::path::{Path, PathBuf};

/// install root に置く起動 exe の名前 (インストーラーの `setup.nsi` と同じ)。
pub const LAUNCHER_FILE: &str = "KotoyoseDesktop.exe";
/// 本体の名前。
pub const APP_FILE: &str = "kotoyose-desktop.exe";

/// インストーラーが記録した版のフォルダ名を使って、本体の場所を作る。フォルダ名が 1 区切りの普通の名前でなければ
/// `None` (記録が壊れていても、install root の外は起動しない)。
pub fn installed_app(root: &Path, folder: &str) -> Option<PathBuf> {
    let plain = folder.starts_with(|c: char| c.is_ascii_digit())
        && !folder.ends_with('.')
        && folder
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-');
    plain.then(|| root.join(folder).join("bin").join(APP_FILE))
}

/// 本体の exe の場所から、隣の版と共通の起動 exe の場所を求める (`<root>\<版>\bin\<exe>` の `<root>`)。
pub fn launcher_for(app: &Path) -> Option<PathBuf> {
    let bin = app.parent()?;
    if !bin.file_name()?.eq_ignore_ascii_case("bin") {
        return None;
    }
    Some(bin.parent()?.parent()?.join(LAUNCHER_FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recorded_folder_must_be_a_plain_version_name() {
        let root = Path::new("/root");
        assert_eq!(
            installed_app(root, "2.6.0-0123abc-dirty-ff"),
            Some(PathBuf::from(
                "/root/2.6.0-0123abc-dirty-ff/bin/kotoyose-desktop.exe"
            ))
        );
        for bad in [
            "", ".", "..", "2.6.0.", "2.6.0 ", "../2.6.0", "2.6.0/..", "2.6.0\\x", "C:", "v2",
        ] {
            assert_eq!(installed_app(root, bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_launcher_sits_two_folders_above_the_app() {
        assert_eq!(
            launcher_for(Path::new("/root/2.6.0/bin/kotoyose-desktop.exe")),
            Some(PathBuf::from("/root/KotoyoseDesktop.exe"))
        );
        // 配置が違う (開発中の build フォルダなど) 場合は無い。
        assert_eq!(
            launcher_for(Path::new("/target/release/kotoyose-desktop.exe")),
            None
        );
        assert_eq!(launcher_for(Path::new("kotoyose-desktop.exe")), None);
    }
}
