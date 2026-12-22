//! 固定の場所に置く起動 exe (`KotoyoseDesktop.exe`) と、版ごとのフォルダにある本体との対応。
//!
//! 本体は `<install root>\<版のフォルダ>\bin\kotoyose-desktop.exe` で、更新のたびに場所が変わる。ピン留めと
//! Start メニューと自動起動は install root 直下の起動 exe を指し、起動 exe がインストーラーの記録
//! (`InstalledBuildDirectory`) から今の版を開く。
//!
//! 起動 exe (`launcher_main.rs`) もこのファイルを取り込むので、標準ライブラリだけを使う。

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// install root に置く起動 exe の名前 (インストーラーの `setup.nsi` と同じ)。
pub const LAUNCHER_FILE: &str = "KotoyoseDesktop.exe";
/// 本体の名前。
pub const APP_FILE: &str = "kotoyose-desktop.exe";
/// サインイン時の起動を登録する `HKCU\...\Run` の値の名前 (インストーラーが消すのと同じ)。
pub const RUN_VALUE: &str = "KotoyoseDesktop";
/// サインインで開かれたことを起動 exe に伝える引数。本体には渡さない。
pub const SIGN_IN_ARG: &str = "--sign-in";

/// `Run` に登録する命令。
pub fn sign_in_command(launcher: &Path) -> String {
    format!("\"{}\" {SIGN_IN_ARG}", launcher.display())
}

/// 起動 exe がすること。
#[derive(Debug, PartialEq, Eq)]
pub enum Launch {
    /// 本体を開く。
    Open { app: PathBuf, args: Vec<OsString> },
    /// サインインで開かれたが、インストールの記録が無い (起動 exe を知らない版のアンインストールで取り残された)。
    /// 自分の `Run` の値を消して、何も出さずに終わる。
    ForgetSignIn,
    /// サインインで開かれたが、記録の版に本体が無い。何も出さずに終わる (入れ直せば、また開く)。
    Quiet,
    /// 利用者が開いたので、理由を出して終わる。
    Fail(&'static str),
}

/// `folder` はインストーラーが記録した版のフォルダ名 (記録が無ければ `None`)。
pub fn plan(
    root: &Path,
    folder: Option<&str>,
    args: impl IntoIterator<Item = OsString>,
    is_file: impl Fn(&Path) -> bool,
) -> Launch {
    let (sign_in, args): (Vec<_>, Vec<_>) = args.into_iter().partition(|arg| arg == SIGN_IN_ARG);
    let signed_in = !sign_in.is_empty();
    let Some(folder) = folder else {
        return if signed_in {
            Launch::ForgetSignIn
        } else {
            Launch::Fail("The installed version is not recorded.")
        };
    };
    match installed_app(root, folder).filter(|app| is_file(app)) {
        Some(app) => Launch::Open { app, args },
        None if signed_in => Launch::Quiet,
        None => Launch::Fail("The Desktop app of the installed version is missing."),
    }
}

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
    fn signing_in_never_shows_an_error_and_the_app_does_not_get_the_flag() {
        let root = Path::new("/root");
        let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        let app = PathBuf::from("/root/2.6.0/bin/kotoyose-desktop.exe");
        let present = |path: &Path| path == app;
        assert_eq!(
            plan(
                root,
                Some("2.6.0"),
                args(&["--sign-in", "--setup", "two words"]),
                present
            ),
            Launch::Open {
                app: app.clone(),
                args: args(&["--setup", "two words"])
            }
        );
        assert_eq!(
            plan(root, None, args(&["--sign-in"]), present),
            Launch::ForgetSignIn
        );
        // 記録はあるが本体が無い (起動 exe を知らない版を上書きした)。登録は残す。
        for folder in ["2.5.9", ".."] {
            assert_eq!(
                plan(root, Some(folder), args(&["--sign-in"]), present),
                Launch::Quiet
            );
        }
        assert!(matches!(
            plan(root, None, args(&[]), present),
            Launch::Fail(_)
        ));
        assert!(matches!(
            plan(root, Some("2.5.9"), args(&["--setup"]), present),
            Launch::Fail(_)
        ));
    }

    #[test]
    fn the_sign_in_command_quotes_the_launcher_and_marks_itself() {
        assert_eq!(
            sign_in_command(Path::new(r"C:\Program Files\K\KotoyoseDesktop.exe")),
            r#""C:\Program Files\K\KotoyoseDesktop.exe" --sign-in"#
        );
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
