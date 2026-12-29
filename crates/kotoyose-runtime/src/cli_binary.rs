//! 利用者が入れた CLI (`claude`・`codex` など) の実行ファイルを探す。
//!
//! Windows では、`Command::new("claude")` は PATH の `claude.exe` しか見つけない。npm が置く `claude.cmd` や、
//! サインインし直すまで PATH に入らない既定のインストール先も、ここで探す。
use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

/// PATH と Windows の既定のインストール先を探す。見つからなければ元の名前を返す (起動のときに失敗して分かる)。
/// パスで指定したものはそのまま返す。
pub fn find(name: &str) -> PathBuf {
    let path = Path::new(name);
    if path.components().count() > 1 {
        return path.into();
    }
    path_executable(name)
        .or_else(|| {
            cfg!(windows)
                .then(|| windows_candidates(name, |key| env::var_os(key)))?
                .into_iter()
                .find(|path| path.is_file())
        })
        .unwrap_or_else(|| name.into())
}

/// PATH にある実行ファイル。Windows では拡張子を補い、ストアの案内 (`WindowsApps`) は除く。
pub fn path_executable(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .filter(|path| !path.as_os_str().is_empty())
        .filter(|path| {
            !cfg!(windows)
                || !path.components().any(|part| {
                    part.as_os_str()
                        .to_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case("WindowsApps"))
                })
        })
        .flat_map(|path| {
            let binary = path.join(name);
            #[cfg(windows)]
            if binary.extension().is_none() {
                return vec![
                    binary.with_extension("exe"),
                    binary.with_extension("cmd"),
                    binary.with_extension("bat"),
                    binary,
                ];
            }
            vec![binary]
        })
        .find(|path| executable(path))
        .and_then(|path| std::path::absolute(path).ok())
}

/// 実行できるファイルか (Windows では、ファイルであること)。
pub fn executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    metadata.is_file()
}

/// PATH 外の既定インストール先を優先順に返す。ファイルの存在は呼び出し側が確認する。
pub fn windows_candidates(name: &str, env: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let exe = format!("{name}.exe");
    let cmd = format!("{name}.cmd");
    let locations: [(&str, &[&str], &str); 6] = [
        ("USERPROFILE", &[".local", "bin"], &exe),
        ("APPDATA", &["npm"], &cmd),
        ("APPDATA", &["npm"], &exe),
        ("LOCALAPPDATA", &["Programs", name], &exe),
        ("LOCALAPPDATA", &["Microsoft", "WinGet", "Links"], &exe),
        ("USERPROFILE", &[".cargo", "bin"], &exe),
    ];
    let provider_locations: &[(&str, &[&str], &str)] = match name {
        "codex" => &[
            (
                "LOCALAPPDATA",
                &["Programs", "OpenAI", "Codex", "bin"],
                &exe,
            ),
            (
                "USERPROFILE",
                &[".codex", "packages", "standalone", "current", "bin"],
                &exe,
            ),
        ],
        "grok" => &[("USERPROFILE", &[".grok", "bin"], &exe)],
        "agent" | "cursor-agent" => &[
            ("LOCALAPPDATA", &["cursor-agent"], &cmd),
            ("LOCALAPPDATA", &["cursor-agent"], &exe),
            ("LOCALAPPDATA", &["cursor-agent"], "cursor-agent.cmd"),
        ],
        "agy" => &[
            ("LOCALAPPDATA", &["agy", "bin"], &exe),
            ("LOCALAPPDATA", &["Programs", "Antigravity", "bin"], &exe),
        ],
        _ => &[],
    };
    locations
        .into_iter()
        .chain(provider_locations.iter().copied())
        .filter_map(|(key, directories, file)| {
            let mut path = PathBuf::from(env(key).filter(|root| !root.is_empty())?);
            path.extend(directories);
            path.push(file);
            Some(path)
        })
        .collect()
}

/// 起動に使う argv。`.cmd` の shim は、分かるものだけ中身の実行ファイルに展開する。
///
/// `.cmd` は cmd.exe が動かすので、改行を含む引数 (複数行の指示文など) を渡せず、長さも 8191 文字までになる。
/// 直接起動すれば、どちらも起きない。中身を読めない shim は、そのまま返す。
pub fn windows_command(path: &Path) -> Vec<String> {
    cursor_shim(path)
        .or_else(|| npm_shim(path))
        .unwrap_or_else(|| vec![path.to_path_buf()])
        .into_iter()
        .map(|part| part.to_string_lossy().into_owned())
        .collect()
}

/// Cursor の shim。一番新しい `versions/<版>` の node.exe と index.js。
fn cursor_shim(path: &Path) -> Option<Vec<PathBuf>> {
    let name = path.file_name()?.to_str()?;
    if !["agent.cmd", "cursor-agent.cmd"]
        .iter()
        .any(|shim| name.eq_ignore_ascii_case(shim))
    {
        return None;
    }
    path.parent()?
        .join("versions")
        .read_dir()
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let node = entry.path().join("node.exe");
            let index = entry.path().join("index.js");
            (entry.file_type().ok()?.is_dir() && node.is_file() && index.is_file())
                .then(|| (entry.file_name(), node, index))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, node, index)| vec![node, index])
}

/// npm (cmd-shim) の `.cmd`。最後の行が `"%dp0%\node_modules\...\<本体>" %*` の形で、本体は exe か node の script。
fn npm_shim(path: &Path) -> Option<Vec<PathBuf>> {
    const LIMIT: u64 = 16 * 1024;
    if !path.extension()?.eq_ignore_ascii_case("cmd") || path.metadata().ok()?.len() > LIMIT {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let line = text.lines().rfind(|line| line.trim_end().ends_with("%*"))?;
    let quoted = line.trim_end().strip_suffix("%*")?.trim_end();
    let target = quoted.strip_suffix('"')?.rsplit_once('"')?.1;
    let relative = target
        .strip_prefix("%dp0%\\")
        .or_else(|| target.strip_prefix("%~dp0\\"))?;
    let folder = path.parent()?;
    let target = relative
        .split('\\')
        .fold(folder.to_path_buf(), |path, part| path.join(part));
    if !target.is_file() {
        return None;
    }
    let extension = target.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "exe" => Some(vec![target]),
        "js" | "cjs" | "mjs" => {
            let beside = folder.join("node.exe");
            let node = if beside.is_file() {
                beside
            } else {
                path_executable("node")?
            };
            Some(vec![node, target])
        }
        _ => None,
    }
}

/// 見つけた CLI を起動する argv。Windows の shim は中身に展開する (`windows_command`)。
pub fn command(path: &Path) -> Vec<String> {
    if cfg!(windows) {
        windows_command(path)
    } else {
        vec![path.to_string_lossy().into_owned()]
    }
}

/// `find` が返した名前かパスが、実際にあるか。実行はしない。
pub fn available(binary: &Path) -> bool {
    if binary.components().count() > 1 {
        executable(binary)
    } else {
        binary
            .to_str()
            .is_some_and(|name| path_executable(name).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shim(folder: &Path, name: &str, last: &str) -> PathBuf {
        let path = folder.join(name);
        std::fs::write(
            &path,
            format!("@ECHO off\r\nGOTO start\r\n:start\r\nSETLOCAL\r\n\r\n{last}\r\n"),
        )
        .unwrap();
        path
    }

    /// 公式インストーラーが入れる場所を、すべて探す。
    #[test]
    fn every_declared_windows_path_is_searched() {
        let folder =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/provider-declarations");
        let mut checked = 0;
        for entry in std::fs::read_dir(folder).unwrap() {
            let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            let declaration: serde_json::Value = serde_json::from_str(&text).unwrap();
            let Some(installer) = declaration.pointer("/platforms/windows-x64/official_installer")
            else {
                continue;
            };
            let name = installer["binary_name"].as_str().unwrap();
            let candidates = windows_candidates(name.trim_end_matches(".exe"), |key| {
                Some(format!("%{key}%").into())
            });
            for path in installer["binary_paths"].as_array().unwrap() {
                let path = Path::new(path.as_str().unwrap());
                assert!(candidates.iter().any(|known| known == path), "{path:?}");
                checked += 1;
            }
        }
        assert!(checked > 0);
    }

    #[test]
    fn an_npm_shim_is_replaced_by_the_program_it_runs() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        let package = folder.join("node_modules").join("tool");
        std::fs::create_dir_all(&package).unwrap();
        for name in ["tool.exe", "tool.js"] {
            std::fs::write(package.join(name), "").unwrap();
        }
        std::fs::write(folder.join("node.exe"), "").unwrap();
        let text = |path: &Path| path.to_string_lossy().into_owned();

        let native = shim(
            folder,
            "claude.cmd",
            r#""%dp0%\node_modules\tool\tool.exe"   %*"#,
        );
        assert_eq!(windows_command(&native), [text(&package.join("tool.exe"))]);
        let script = shim(
            folder,
            "codex.CMD",
            r#"endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\node_modules\tool\tool.js" %*"#,
        );
        assert_eq!(
            windows_command(&script),
            [
                text(&folder.join("node.exe")),
                text(&package.join("tool.js"))
            ]
        );
    }

    #[test]
    fn an_unknown_shim_is_run_as_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        for (name, last) in [
            ("a.cmd", r#""%dp0%\node_modules\gone.exe" %*"#),
            ("b.cmd", r#"call "%SOMEWHERE%\tool.exe" %*"#),
            ("c.cmd", "echo nothing to run"),
            ("d.bat", r#""%dp0%\d.bat" %*"#),
        ] {
            let path = shim(folder, name, last);
            assert_eq!(
                windows_command(&path),
                [path.to_string_lossy().into_owned()],
                "{name}"
            );
        }
    }
}
