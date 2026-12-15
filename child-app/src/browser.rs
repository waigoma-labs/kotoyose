//! Linux でブラウザを開く。WSL では Windows 側のブラウザを呼ぶ。

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// 起動方法の判断材料。環境の読み取りと判断を分け、判断だけをテストできるようにする。
#[derive(Debug, Default, Clone, Copy)]
pub struct Env {
    pub wsl: bool,
    pub wslview: bool,
    pub display: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub dir: Option<PathBuf>,
}

impl Env {
    pub fn detect() -> Self {
        let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        let wsl = set("WSL_DISTRO_NAME")
            || set("WSL_INTEROP")
            || std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .is_ok_and(|release| is_wsl_release(&release));
        Self {
            wsl,
            wslview: wsl && in_path("wslview"),
            display: set("DISPLAY") || set("WAYLAND_DISPLAY"),
        }
    }
}

pub fn is_wsl_release(release: &str) -> bool {
    release.to_ascii_lowercase().contains("microsoft")
}

fn in_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

pub fn launch(env: Env, url: &str) -> Option<Launch> {
    let url = OsStr::new(url);
    if env.wsl {
        return Some(if env.wslview {
            Launch {
                program: "wslview".into(),
                args: vec![url.into()],
                dir: None,
            }
        } else {
            // 引数は別々に渡す (シェルを通さない)。/mnt/c で実行して UNC パスの警告を避ける。
            Launch {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "start".into(), "".into(), url.into()],
                dir: Some(Path::new("/mnt/c").to_path_buf()),
            }
        });
    }
    env.display.then(|| Launch {
        program: "xdg-open".into(),
        args: vec![url.into()],
        dir: None,
    })
}

/// ブラウザを起動して待たずに戻る。開けなくても URL は別途出力済みなので、失敗はログだけに残す。
pub fn open(url: &str) {
    let Some(launch) = launch(Env::detect(), url) else {
        return;
    };
    let mut command = Command::new(&launch.program);
    command
        .args(&launch.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = launch.dir.as_ref().filter(|dir| dir.is_dir()) {
        command.current_dir(dir);
    }
    match command.spawn() {
        Ok(mut child) => {
            // ゾンビ化を避けるだけの待機。呼び出しは塞がない。
            let _ = std::thread::Builder::new()
                .name("kotoyose-browser".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
        Err(error) => tracing::debug!("browser launch failed: {}", error.kind()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_is_detected_from_the_kernel_release() {
        assert!(is_wsl_release("5.15.167.4-microsoft-standard-WSL2\n"));
        assert!(is_wsl_release("4.4.0-19041-Microsoft"));
        assert!(!is_wsl_release("6.8.0-generic"));
    }

    #[test]
    fn wsl_prefers_wslview_then_cmd_start() {
        let url = "http://127.0.0.1:1/#t";
        let view = launch(
            Env {
                wsl: true,
                wslview: true,
                display: true,
            },
            url,
        )
        .unwrap();
        assert_eq!(view.program, "wslview");
        assert_eq!(view.args, [OsString::from(url)]);
        let cmd = launch(
            Env {
                wsl: true,
                ..Env::default()
            },
            url,
        )
        .unwrap();
        assert_eq!(cmd.program, "cmd.exe");
        assert_eq!(cmd.args, ["/c", "start", "", url].map(OsString::from));
        assert_eq!(cmd.dir.as_deref(), Some(Path::new("/mnt/c")));
    }

    #[test]
    fn desktop_sessions_use_xdg_open_and_headless_does_nothing() {
        let url = "http://127.0.0.1:1/#t";
        let desktop = launch(
            Env {
                display: true,
                ..Env::default()
            },
            url,
        )
        .unwrap();
        assert_eq!(desktop.program, "xdg-open");
        assert!(launch(Env::default(), url).is_none());
    }
}
