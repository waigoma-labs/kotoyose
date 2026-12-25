//! `desktop.json` (Console の URL と窓の位置・大きさ) と、状態フォルダの場所。
//!
//! 状態フォルダは Child と同じ (`KOTOYOSE_CHILD_HOME`、Windows は `%LOCALAPPDATA%\kotoyose-child`)。
//! 秘密は持たない。Console の Cookie は WebView2 のプロファイル (`desktop-webview`) にあり、この exe は読まない。

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::console_url::{ConsoleUrl, ConsoleUrlError};

pub const FILE_NAME: &str = "desktop.json";
/// WebView2 のプロファイル (Cookie を含む) を置くフォルダ名。
pub const PROFILE_DIR: &str = "desktop-webview";

const MIN_WIDTH: u32 = 480;
const MIN_HEIGHT: u32 = 320;
const MAX_SIDE: u32 = 16_384;
/// 前回の位置を使うために、モニターと重なっていてほしい最小の大きさ。
const MIN_VISIBLE: (i64, i64) = (100, 40);

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// `https://host[:port]`。未設定なら初回の入力画面を出す。
    pub console_url: Option<String>,
    pub window: Option<WindowState>,
    /// 更新で自動の再起動を試した版のフォルダ名。同じ版へは繰り返さない。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_restarted_for: Option<String>,
}

/// 窓の位置と大きさ (物理ピクセル)。位置は外枠の左上、大きさは内側。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowState {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl WindowState {
    /// 大きさを許す範囲へ収める。
    pub fn clamped(self) -> Self {
        Self {
            width: self.width.clamp(MIN_WIDTH, MAX_SIDE),
            height: self.height.clamp(MIN_HEIGHT, MAX_SIDE),
            ..self
        }
    }

    /// 窓の位置がどれかのモニターに十分重なるか。外れていたら位置は使わない (外した画面を抜いた後など)。
    pub fn is_visible_on(&self, monitors: &[Rect]) -> bool {
        let (left, top) = (i64::from(self.x), i64::from(self.y));
        let (right, bottom) = (left + i64::from(self.width), top + i64::from(self.height));
        monitors.iter().any(|monitor| {
            let (m_left, m_top) = (i64::from(monitor.x), i64::from(monitor.y));
            let (m_right, m_bottom) = (
                m_left + i64::from(monitor.width),
                m_top + i64::from(monitor.height),
            );
            right.min(m_right) - left.max(m_left) >= MIN_VISIBLE.0
                && bottom.min(m_bottom) - top.max(m_top) >= MIN_VISIBLE.1
        })
    }
}

impl Config {
    /// 保存済みの Console の URL。壊れていたら `None` (入力し直してもらう)。
    pub fn console(&self) -> Option<Result<ConsoleUrl, ConsoleUrlError>> {
        self.console_url.as_deref().map(ConsoleUrl::parse)
    }

    pub fn path(home: &Path) -> PathBuf {
        home.join(FILE_NAME)
    }

    /// ファイルが無ければ既定値。壊れていればエラー (`InvalidData`)。そのほかの読み込みエラーもそのまま返す。
    pub fn load(home: &Path) -> io::Result<Self> {
        match fs::read(Self::path(home)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    /// 起動時の読み込み。失敗しても起動はできるが、**保存してよいか**を一緒に返す。
    ///
    /// - 壊れた中身 (`InvalidData`): `desktop.json.bad` へ退避して既定値で始める。退避できたら保存してよい。
    /// - 一時的に読めないだけ (ロック、権限など) の場合: 本物の設定を既定値で上書きしないよう、保存しない。
    pub fn load_or_recover(home: &Path) -> (Self, Persistence) {
        match Self::load(home) {
            Ok(config) => (config, Persistence::Writable),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                let path = Self::path(home);
                let backup = path.with_extension("json.bad");
                match fs::rename(&path, &backup) {
                    Ok(()) => (Self::default(), Persistence::Writable),
                    Err(_) => (Self::default(), Persistence::ReadOnly),
                }
            }
            Err(_) => (Self::default(), Persistence::ReadOnly),
        }
    }

    /// 一時ファイルへ書き、ディスクへ流してから置き換える。途中で止まっても元のファイルは壊れない。
    pub fn save(&self, home: &Path) -> io::Result<()> {
        fs::create_dir_all(home)?;
        let path = Self::path(home);
        let temporary = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        let written = fs::File::create(&temporary).and_then(|mut file| {
            file.write_all(&bytes)?;
            file.sync_all()
        });
        written
            .and_then(|()| fs::rename(&temporary, &path))
            .inspect_err(|_| {
                let _ = fs::remove_file(&temporary);
            })
    }
}

/// 設定ファイルへ書いてよいか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Persistence {
    Writable,
    /// 読み込みに失敗したままなので、既存の設定を壊さないように保存しない (メモリ上では動く)。
    ReadOnly,
}

/// 窓の位置と大きさの記憶。最大化・最小化の間は通常の窓の値を覚えたままにする。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowMemory {
    normal: Option<WindowState>,
}

impl WindowMemory {
    /// 保存済みの値から始める (最大化のまま起動して閉じても、通常の窓の値は消えない)。
    pub fn new(saved: Option<WindowState>) -> Self {
        Self {
            normal: saved.map(|state| WindowState {
                maximized: false,
                ..state
            }),
        }
    }

    /// 通常の窓の現在値。取れなかった (最大化・最小化中など) ときは `None` で、前の値を保つ。
    pub fn observe(&mut self, current: Option<WindowState>) {
        if let Some(current) = current {
            self.normal = Some(WindowState {
                maximized: false,
                ..current
            });
        }
    }

    /// 閉じるときに保存する値。
    pub fn to_save(&self, maximized: bool) -> Option<WindowState> {
        self.normal.map(|state| WindowState { maximized, ..state })
    }
}

/// 状態フォルダを決める。Child の `state::home()` と同じ規則 (環境変数は引数で渡す)。
pub fn state_home(env: impl Fn(&str) -> Option<String>, windows: bool) -> Option<PathBuf> {
    let nonempty = |key: &str| {
        env(key)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    let profile = nonempty(if windows { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let path = if let Some(value) = nonempty("KOTOYOSE_CHILD_HOME") {
        if value == "~" {
            profile?
        } else if let Some(rest) = value
            .strip_prefix("~/")
            .or_else(|| windows.then(|| value.strip_prefix("~\\")).flatten())
        {
            profile?.join(rest)
        } else {
            PathBuf::from(value)
        }
    } else if windows {
        match nonempty("LOCALAPPDATA") {
            Some(path) => PathBuf::from(path),
            None => profile?.join("AppData").join("Local"),
        }
        .join("kotoyose-child")
    } else {
        profile?.join(".local").join("share").join("kotoyose-child")
    };
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn state_home_follows_the_child_rules() {
        assert_eq!(
            state_home(env(&[("LOCALAPPDATA", r"C:\Users\a\AppData\Local")]), true),
            Some(PathBuf::from(r"C:\Users\a\AppData\Local").join("kotoyose-child"))
        );
        assert_eq!(
            state_home(env(&[("USERPROFILE", r"C:\Users\a")]), true),
            Some(
                PathBuf::from(r"C:\Users\a")
                    .join("AppData")
                    .join("Local")
                    .join("kotoyose-child")
            )
        );
        assert_eq!(
            state_home(env(&[("HOME", "/srv/a")]), false),
            Some(PathBuf::from("/srv/a/.local/share/kotoyose-child"))
        );
        assert_eq!(
            state_home(
                env(&[("KOTOYOSE_CHILD_HOME", "/data/child"), ("HOME", "/srv/a")]),
                false
            ),
            Some(PathBuf::from("/data/child"))
        );
        assert_eq!(
            state_home(
                env(&[("KOTOYOSE_CHILD_HOME", "~/kc"), ("HOME", "/srv/a")]),
                false
            ),
            Some(PathBuf::from("/srv/a/kc"))
        );
        assert_eq!(
            state_home(env(&[("KOTOYOSE_CHILD_HOME", "  "), ("HOME", "/h")]), false),
            Some(PathBuf::from("/h/.local/share/kotoyose-child"))
        );
        assert_eq!(state_home(env(&[]), false), None);
    }

    #[test]
    fn missing_file_is_the_default_and_round_trips() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(Config::load(home.path()).unwrap(), Config::default());
        let config = Config {
            console_url: Some("https://harness.example.com".into()),
            window: Some(WindowState {
                x: -10,
                y: 20,
                width: 1180,
                height: 820,
                maximized: true,
            }),
            auto_restarted_for: Some("2.7.0-0123abc".into()),
        };
        config.save(home.path()).unwrap();
        assert_eq!(Config::load(home.path()).unwrap(), config);
        assert!(
            !Config::path(home.path())
                .with_extension("json.tmp")
                .exists()
        );
    }

    #[test]
    fn save_creates_the_folder_and_replaces_an_existing_file() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("nested").join("kotoyose-child");
        Config {
            console_url: Some("https://a.example.com".into()),
            ..Config::default()
        }
        .save(&home)
        .unwrap();
        Config {
            console_url: Some("https://b.example.com".into()),
            ..Config::default()
        }
        .save(&home)
        .unwrap();
        assert_eq!(
            Config::load(&home).unwrap().console_url.as_deref(),
            Some("https://b.example.com")
        );
    }

    #[test]
    fn broken_or_partial_files_are_handled() {
        let home = tempfile::tempdir().unwrap();
        fs::write(Config::path(home.path()), b"{not json").unwrap();
        assert_eq!(
            Config::load(home.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::write(
            Config::path(home.path()),
            br#"{"window":{"x":1,"y":2,"width":3,"height":4}}"#,
        )
        .unwrap();
        let config = Config::load(home.path()).unwrap();
        assert_eq!(config.console_url, None);
        assert!(!config.window.unwrap().maximized);
        // 将来の項目を足した版が書いたファイルでも読める。
        fs::write(
            Config::path(home.path()),
            br#"{"console_url":"https://a.example.com","future":1}"#,
        )
        .unwrap();
        assert!(
            Config::load(home.path())
                .unwrap()
                .console()
                .unwrap()
                .is_ok()
        );
    }

    #[test]
    fn a_saved_url_that_no_longer_validates_is_reported() {
        let config = Config {
            console_url: Some("http://example.com".into()),
            ..Config::default()
        };
        assert_eq!(
            config.console().unwrap().unwrap_err(),
            ConsoleUrlError::InsecureScheme
        );
        assert!(Config::default().console().is_none());
    }

    #[test]
    fn window_size_is_clamped() {
        let state = WindowState {
            x: 0,
            y: 0,
            width: 10,
            height: 99_999,
            maximized: false,
        }
        .clamped();
        assert_eq!((state.width, state.height), (MIN_WIDTH, MAX_SIDE));
    }

    #[test]
    fn window_must_overlap_a_monitor() {
        let monitor = Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let second = Rect {
            x: 1920,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let state = |x, y| WindowState {
            x,
            y,
            width: 1000,
            height: 700,
            maximized: false,
        };
        assert!(state(100, 100).is_visible_on(&[monitor]));
        assert!(state(1900, 100).is_visible_on(&[monitor, second]));
        // 外した 2 枚目の画面にあった窓は、1 枚目だけでは見えない。
        assert!(!state(2500, 100).is_visible_on(&[monitor]));
        assert!(!state(-2000, 100).is_visible_on(&[monitor]));
        // minimized の窓の位置 (-32000) を使わない。
        assert!(!state(-32000, -32000).is_visible_on(&[monitor, second]));
        // 端で少しだけ重なるだけなら使わない。
        assert!(!state(1900, 100).is_visible_on(&[monitor]));
        assert!(!state(100, 1060).is_visible_on(&[monitor]));
        assert!(!state(0, 0).is_visible_on(&[]));
    }

    #[test]
    fn a_window_closed_while_maximized_keeps_its_normal_size() {
        let saved = WindowState {
            x: 10,
            y: 20,
            width: 900,
            height: 600,
            maximized: false,
        };
        let mut memory = WindowMemory::new(Some(saved));
        // 最大化のまま起動した。値が取れない間は保存済みの値を保つ。
        memory.observe(None);
        assert_eq!(
            memory.to_save(true),
            Some(WindowState {
                maximized: true,
                ..saved
            })
        );
        // 通常の窓が動いたら新しい値を覚える。最大化の印は閉じるときに決める。
        let moved = WindowState {
            x: 50,
            y: 60,
            width: 1000,
            height: 700,
            maximized: true,
        };
        memory.observe(Some(moved));
        assert_eq!(
            memory.to_save(false),
            Some(WindowState {
                maximized: false,
                ..moved
            })
        );
        assert_eq!(WindowMemory::new(None).to_save(true), None);
        // 保存済みの `maximized: true` から始めても、通常の値として扱う。
        let remembered = WindowMemory::new(Some(WindowState {
            maximized: true,
            ..saved
        }));
        assert_eq!(remembered.to_save(false), Some(saved));
    }

    #[test]
    fn a_broken_file_is_moved_aside_and_the_next_save_is_allowed() {
        let home = tempfile::tempdir().unwrap();
        fs::write(Config::path(home.path()), b"{not json").unwrap();
        let (config, persistence) = Config::load_or_recover(home.path());
        assert_eq!(config, Config::default());
        assert_eq!(persistence, Persistence::Writable);
        assert_eq!(
            fs::read(home.path().join("desktop.json.bad")).unwrap(),
            b"{not json"
        );
        assert!(!Config::path(home.path()).exists());
    }

    #[test]
    fn an_unreadable_file_is_left_alone_and_never_saved_over() {
        let home = tempfile::tempdir().unwrap();
        // 読めない状態の代わりに、同名のフォルダを置く (読み込みは NotFound でも InvalidData でもない失敗になる)。
        fs::create_dir(Config::path(home.path())).unwrap();
        let (config, persistence) = Config::load_or_recover(home.path());
        assert_eq!(config, Config::default());
        assert_eq!(persistence, Persistence::ReadOnly);
        assert!(Config::path(home.path()).is_dir());
        // 正常なファイルは書いてよい。
        let clean = tempfile::tempdir().unwrap();
        assert_eq!(
            Config::load_or_recover(clean.path()),
            (Config::default(), Persistence::Writable)
        );
    }
}
