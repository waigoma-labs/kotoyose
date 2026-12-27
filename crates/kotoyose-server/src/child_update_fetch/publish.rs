//! 公開レイアウトの書き出し。`scripts/publish-child-update.sh` と同じ構造にする。
//!
//! `<platform>/.release-*/` にパッケージと `offer.json` を置き、`current` シンボリックリンクを
//! アトミックに差し替える。
use super::FetchError;
use std::path::{Path, PathBuf};

#[cfg(unix)]
const SNAPSHOT_PREFIX: &str = ".release-";

/// 空の snapshot ディレクトリを作る (0700)。
pub(super) fn new_snapshot(platform_dir: &Path) -> Result<PathBuf, FetchError> {
    #[cfg(not(unix))]
    {
        let _ = platform_dir;
        Err(FetchError::Unsupported)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let io = |error: std::io::Error| {
            tracing::warn!(%error, "child update snapshot could not be created");
            FetchError::Io
        };
        std::fs::create_dir_all(platform_dir).map_err(io)?;
        let path = platform_dir.join(format!(
            "{SNAPSHOT_PREFIX}{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(io)?;
        Ok(path)
    }
}

/// `snapshot` を `current` にして、古い snapshot を片付ける。
/// 失敗しても `current` は元のまま。
pub(super) fn publish(snapshot: &Path) -> Result<(), FetchError> {
    #[cfg(not(unix))]
    {
        let _ = snapshot;
        Err(FetchError::Unsupported)
    }
    #[cfg(unix)]
    {
        let io = |error: std::io::Error| {
            tracing::warn!(%error, "child update publication failed");
            FetchError::Io
        };
        let platform_dir = snapshot.parent().ok_or(FetchError::Io)?;
        let name = snapshot
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| n.starts_with(SNAPSHOT_PREFIX))
            .ok_or(FetchError::Io)?;
        let current = platform_dir.join("current");
        let previous = std::fs::read_link(&current)
            .ok()
            .and_then(|target| target.file_name().map(|n| n.to_owned()))
            .and_then(|n| n.to_str().map(str::to_owned))
            .filter(|n| n.starts_with(SNAPSHOT_PREFIX) && n != name);
        let link = platform_dir.join(format!("{name}-current"));
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(name, &link).map_err(io)?;
        if let Err(error) = std::fs::rename(&link, &current) {
            let _ = std::fs::remove_file(&link);
            return Err(io(error));
        }
        prune(platform_dir, name, previous.as_deref());
        Ok(())
    }
}

/// 現在と直前の snapshot は残し、直前より古いものだけ消す。直前が無ければ何も消さない。
#[cfg(unix)]
fn prune(platform_dir: &Path, current: &str, previous: Option<&str>) {
    let Some(previous) = previous else { return };
    let Ok(limit) =
        std::fs::symlink_metadata(platform_dir.join(previous)).and_then(|m| m.modified())
    else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(platform_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with(SNAPSHOT_PREFIX) || name == current || name == previous {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.is_dir() && meta.modified().is_ok_and(|modified| modified < limit) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}
