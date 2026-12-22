//! Child が roots の内側であっても Host に中身を渡さない場所。Host の `linked_paths` と同じ規則を、この機械の配置に当てる。
use kotoyose_runtime::isolation::{CLI_DIRECTORIES, CREDENTIAL_DIRECTORIES, CREDENTIAL_FILES};
use std::path::{Component, Path, PathBuf};

/// ホームからの相対で、Child と Host の状態・受け取り場の場所。Windows の `%LOCALAPPDATA%` の下も同じ名前。
const STATE_DIRECTORIES: &[&str] = &[
    ".local/share/kotoyose",
    ".local/share/kotoyose-child",
    ".local/share/kotoyose-files",
    "AppData/Local/kotoyose",
    "AppData/Local/kotoyose-child",
    "AppData/Local/kotoyose-files",
    "AppData/Roaming/gcloud",
    "AppData/Roaming/gnupg",
];

pub(super) struct Protected {
    denied: Vec<PathBuf>,
    /// (CLI の置き場, その中で渡してよい skills)。
    cli: Vec<(PathBuf, PathBuf)>,
}

impl Protected {
    /// `state` は実行中の Child の状態の場所、`inbox` は実際に使っている受け取り場。
    pub(super) fn new(state: &Path, inbox: Option<&Path>) -> Self {
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        let homes: Vec<PathBuf> = ["HOME", "USERPROFILE"]
            .into_iter()
            .filter_map(var)
            .collect();
        let mut own = vec![state.to_path_buf()];
        own.extend(inbox.map(Path::to_path_buf));
        // `%LOCALAPPDATA%`・`%APPDATA%` がホームの外に移されている構成。
        if let Some(local) = var("LOCALAPPDATA") {
            own.extend(["kotoyose", "kotoyose-child", "kotoyose-files"].map(|n| local.join(n)));
        }
        if let Some(roaming) = var("APPDATA") {
            own.extend(["gcloud", "gnupg"].map(|n| roaming.join(n)));
        }
        Self::with(&homes, own)
    }

    fn with(homes: &[PathBuf], own: Vec<PathBuf>) -> Self {
        let mut denied: Vec<PathBuf> = ["/proc", "/sys", "/dev"].map(PathBuf::from).into();
        denied.extend(own);
        let mut cli = Vec::new();
        for home in homes {
            denied.extend(
                CREDENTIAL_DIRECTORIES
                    .iter()
                    .chain(CREDENTIAL_FILES)
                    .chain(STATE_DIRECTORIES)
                    .map(|relative| home.join(relative)),
            );
            cli.extend(CLI_DIRECTORIES.iter().map(|directory| {
                let directory = home.join(directory);
                let skills = directory.join("skills");
                (directory, skills)
            }));
        }
        Self { denied, cli }
    }

    /// `resolved` は開いたファイルの実パス。要求されたパスで判定すると、link の先が素通りする。
    pub(super) fn contains(&self, resolved: &Path) -> bool {
        // NTFS の代替ストリーム付きの名前は、下の一覧と一致しないまま中身に届くので断る。
        if cfg!(windows)
            && resolved.components().any(|part| {
                matches!(part, Component::Normal(name) if name.to_string_lossy().contains(':'))
            })
        {
            return true;
        }
        self.denied.iter().any(|root| under(resolved, root))
            || self
                .cli
                .iter()
                .any(|(directory, skills)| under(resolved, directory) && !under(resolved, skills))
    }
}

/// `root` が link のときは解決先も守る。
fn under(path: &Path, root: &Path) -> bool {
    path.starts_with(root) || root.canonicalize().is_ok_and(|root| path.starts_with(root))
}

#[cfg(test)]
#[path = "protected_tests.rs"]
mod tests;
