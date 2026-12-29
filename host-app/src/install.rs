//! インストーラー (`child-app/installer/setup.nsi`) が作る配置: `<root>\<版のフォルダ>\bin\<exe>`。
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub const HOST_FILE: &str = "kotoyose-host.exe";
pub const SERVER_FILE: &str = "kotoyose-server.exe";
const DESKTOP_FILE: &str = "kotoyose-desktop.exe";
/// install root に置く、デスクトップアプリの起動 exe。
const DESKTOP_LAUNCHER: &str = "KotoyoseDesktop.exe";
/// インストーラーが版のフォルダに置く印。これがあるフォルダだけを消す。
const MARKER: &str = "kotoyose-child.install";
/// 入れている途中の印。
const PENDING: &str = "kotoyose-child.pending";
/// 消す途中のフォルダの名前の前に付ける。
const REMOVING: &str = "removing-";

/// 動いている exe のいる版。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub root: PathBuf,
    pub folder: String,
}

impl Place {
    /// 配置が違う (開発中の build フォルダなど) なら `None`。
    pub fn of(exe: &Path) -> Option<Self> {
        let bin = exe.parent()?;
        let version = bin.parent()?;
        let folder = version.file_name()?.to_str()?.to_owned();
        (bin.file_name()?.eq_ignore_ascii_case("bin") && is_version(&folder)).then_some(Self {
            root: version.parent()?.to_owned(),
            folder,
        })
    }

    fn bin(&self, folder: &str) -> PathBuf {
        self.root.join(folder).join("bin")
    }

    /// インストーラーの記録 `recorded` が、入れ終わった別の版を指していれば、その見張り役の exe。
    pub fn successor(&self, recorded: Option<&str>) -> Option<PathBuf> {
        recorded
            .filter(|folder| is_version(folder) && !folder.eq_ignore_ascii_case(&self.folder))
            .filter(|folder| !self.root.join(folder).join(PENDING).exists())
            .map(|folder| self.bin(folder).join(HOST_FILE))
            .filter(|exe| exe.is_file())
    }

    /// この版と一緒に入れたデスクトップアプリの起動 exe。
    pub fn desktop(&self) -> Option<PathBuf> {
        let launcher = self.root.join(DESKTOP_LAUNCHER);
        (launcher.is_file() && self.bin(&self.folder).join(DESKTOP_FILE).is_file())
            .then_some(launcher)
    }

    /// 前の版のフォルダを消す。使っている途中のもの (開いたままのデスクトップアプリなど) は残し、次の機会に消す。
    pub fn remove_others(&self) -> io::Result<Vec<String>> {
        let mut removed = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let version = name.strip_prefix(REMOVING).unwrap_or(&name);
            if !is_version(version)
                || version.eq_ignore_ascii_case(&self.folder)
                || !entry.file_type()?.is_dir()
                || !entry.path().join(MARKER).is_file()
                || entry.path().join(PENDING).exists()
            {
                continue;
            }
            // 中のファイルを誰かが開いていると、フォルダの名前は変えられない。半分だけ消えるのを防ぐ。
            let target = self.root.join(format!("{REMOVING}{version}"));
            if entry.path() != target && fs::rename(entry.path(), &target).is_err() {
                continue;
            }
            // 印は最後に消す。途中で止まっても、次の機会かアンインストールで消える。
            for part in fs::read_dir(&target)? {
                let part = part?;
                if part.file_name() != MARKER {
                    let _ = if part.file_type()?.is_dir() {
                        fs::remove_dir_all(part.path())
                    } else {
                        fs::remove_file(part.path())
                    };
                }
            }
            if fs::read_dir(&target)?.count() == 1 {
                fs::remove_dir_all(&target)?;
                removed.push(version.to_owned());
            }
        }
        Ok(removed)
    }
}

/// インストーラーが付ける版のフォルダ名の形 (`2.8.0`、`2.8.0-<build>`)。
fn is_version(folder: &str) -> bool {
    folder.starts_with(|c: char| c.is_ascii_digit())
        && !folder.ends_with('.')
        && folder
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(root: &Path, folder: &str, marked: bool) {
        let bin = root.join(folder).join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join(HOST_FILE), []).unwrap();
        if marked {
            fs::write(root.join(folder).join(MARKER), []).unwrap();
        }
    }

    #[test]
    fn knows_the_version_it_runs_from() {
        assert_eq!(
            Place::of(Path::new("/k/2.8.0-abc/bin/kotoyose-host.exe")),
            Some(Place {
                root: "/k".into(),
                folder: "2.8.0-abc".into()
            })
        );
        for other in [
            "/target/release/kotoyose-host.exe",
            "/k/v2/bin/x.exe",
            "x.exe",
        ] {
            assert_eq!(Place::of(Path::new(other)), None, "{other}");
        }
    }

    #[test]
    fn hands_over_only_to_another_installed_version() {
        let dir = tempfile::tempdir().unwrap();
        version(dir.path(), "2.8.0", true);
        version(dir.path(), "2.8.1-abc", true);
        let place = Place {
            root: dir.path().into(),
            folder: "2.8.0".into(),
        };
        assert_eq!(
            place.successor(Some("2.8.1-abc")),
            Some(dir.path().join("2.8.1-abc/bin").join(HOST_FILE))
        );
        for none in [
            None,
            Some("2.8.0"),
            Some("2.9.0"),
            Some("../2.8.1-abc"),
            Some(""),
        ] {
            assert_eq!(place.successor(none), None, "{none:?}");
        }
        // 記録は先に変わる。インストーラーが終わるまでは、まだ取り消されうる。
        fs::write(dir.path().join("2.8.1-abc").join(PENDING), []).unwrap();
        assert_eq!(place.successor(Some("2.8.1-abc")), None);
    }

    #[test]
    fn the_desktop_app_needs_the_launcher_and_this_version() {
        let dir = tempfile::tempdir().unwrap();
        version(dir.path(), "2.8.0", true);
        let place = Place {
            root: dir.path().into(),
            folder: "2.8.0".into(),
        };
        fs::write(dir.path().join(DESKTOP_LAUNCHER), []).unwrap();
        assert_eq!(place.desktop(), None);
        fs::write(dir.path().join("2.8.0/bin").join(DESKTOP_FILE), []).unwrap();
        assert_eq!(place.desktop(), Some(dir.path().join(DESKTOP_LAUNCHER)));
    }

    #[test]
    fn removes_other_installed_versions_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["2.7.0", "2.8.0", "removing-2.6.0"] {
            version(dir.path(), folder, true);
        }
        // 印の無いフォルダ (入れている途中か、利用者のもの) には触らない。
        version(dir.path(), "2.9.0", false);
        version(dir.path(), "2.9.1", true);
        fs::write(dir.path().join("2.9.1").join(PENDING), []).unwrap();
        fs::create_dir(dir.path().join("notes")).unwrap();
        fs::write(dir.path().join("Uninstall.exe"), []).unwrap();
        let place = Place {
            root: dir.path().into(),
            folder: "2.8.0".into(),
        };
        let mut removed = place.remove_others().unwrap();
        removed.sort();
        assert_eq!(removed, ["2.6.0", "2.7.0"]);
        let mut left: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["2.8.0", "2.9.0", "2.9.1", "Uninstall.exe", "notes"]);
    }
}
