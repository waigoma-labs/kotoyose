//! 隔離した Claude Code の会話ごとのセッション置き場 (`<data>/bridge-sessions/<会話>/<owner>/`)。
//! 認証ディレクトリを持たない接続では、隔離実行の `/home` が消えるとセッションも消えるため、
//! この永続ディレクトリを `CLAUDE_CONFIG_DIR` に渡して `--resume` を効かせる。
use kotoyose_domain::{Connection, Driver};
use kotoyose_protocol::rewind::ForkFrom;
use kotoyose_runtime::{RuntimeError, isolation, session_store};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// 既定の置き場。他の Host 状態と同じ `~/.local/share/kotoyose` 配下。
pub(crate) fn default_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join(".local/share/kotoyose/bridge-sessions")
}

/// 会話キーや owner は任意の文字列なので、パスには hash した値だけを使う。
fn component(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))[..32].to_owned()
}

/// この接続の隔離実行が、会話ごとの設定ディレクトリを必要とするか。
/// 認証ディレクトリがある接続は、そのディレクトリがセッションを保持する。
pub(crate) fn needed(connection: &Connection, isolated: bool, on_child: bool) -> bool {
    isolated
        && !on_child
        && connection.driver == Driver::Claude
        && isolation::auth_directory(&connection.auth).is_none()
}

/// 分岐元。分岐が許可された (記録された) 会話と owner の置き場だけから複製する。
pub(crate) struct ForkSource<'a> {
    pub fork: &'a ForkFrom,
    pub conversation: &'a str,
    pub owner: &'a str,
}

/// 会話のディレクトリを用意する。分岐のときは分岐元のセッションを複製する (分岐元の置き場は公開しない)。
pub(crate) fn prepare(
    base: &Path,
    owner: &str,
    conversation: &str,
    fork: Option<ForkSource<'_>>,
) -> Result<PathBuf, RuntimeError> {
    let dir = session_store::config_dir(base, &component(conversation), &component(owner))?;
    if let Some(source) = fork {
        // 保存済みのセッションが無ければ何もしない (従来どおり CLI が失敗を返す)。
        session_store::copy_session(
            base,
            &component(source.conversation),
            &component(source.owner),
            &source.fork.session_id,
            &dir,
        )?;
    }
    Ok(dir)
}

/// 会話を削除したとき、その置き場も消す。失敗しても削除自体は成功させ、警告だけ残す。
pub(crate) fn forget(base: &Path, conversation: &str) {
    if let Err(error) = session_store::remove(base, &component(conversation)) {
        tracing::warn!(%error, "could not remove the Claude session directory of a deleted conversation");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kotoyose_domain::{AuthConfig, DataPolicy, Placement};

    fn connection(auth: AuthConfig) -> Connection {
        Connection {
            driver: Driver::Claude,
            auth,
            on: Placement::Local,
            provider: None,
            data_policy: DataPolicy::TrainingAllowed,
            show_quota: false,
            env: Default::default(),
        }
    }

    #[test]
    fn only_isolated_claude_without_an_auth_directory_needs_one() {
        let bridge = connection(AuthConfig::Bridge {
            connection: "up".into(),
            tools: None,
        });
        assert!(needed(&bridge, true, false));
        assert!(!needed(&bridge, false, false));
        assert!(!needed(&bridge, true, true));
        let subscription = |config_dir: Option<&str>| {
            connection(AuthConfig::Subscription {
                config_dir: config_dir.map(Into::into),
                home: None,
            })
        };
        assert!(needed(&subscription(None), true, false));
        assert!(!needed(&subscription(Some("/x")), true, false));
        let mut codex = subscription(None);
        codex.driver = Driver::Codex;
        assert!(!needed(&codex, true, false));
    }

    #[test]
    fn directories_are_per_conversation_and_owner_with_hashed_names() {
        let base = tempfile::tempdir().unwrap();
        let a = prepare(base.path(), "admin", "../../etc", None).unwrap();
        assert!(a.starts_with(base.path()));
        assert_eq!(a.strip_prefix(base.path()).unwrap().components().count(), 2);
        assert_ne!(a, prepare(base.path(), "admin", "other", None).unwrap());
        assert_ne!(a, prepare(base.path(), "key", "../../etc", None).unwrap());
        assert_eq!(a, prepare(base.path(), "admin", "../../etc", None).unwrap());
    }

    #[test]
    fn fork_copies_the_source_session_and_forget_removes_the_directory() {
        let base = tempfile::tempdir().unwrap();
        let source = prepare(base.path(), "admin", "src", None).unwrap();
        std::fs::create_dir_all(source.join("projects/p")).unwrap();
        std::fs::write(source.join("projects/p/sid.jsonl"), "x").unwrap();
        let fork = ForkFrom {
            session_id: "sid".into(),
            at: "turn".into(),
        };
        let dest = prepare(
            base.path(),
            "admin",
            "dst",
            Some(ForkSource {
                fork: &fork,
                conversation: "src",
                owner: "admin",
            }),
        )
        .unwrap();
        assert!(dest.join("projects/p/sid.jsonl").is_file());
        forget(base.path(), "dst");
        assert!(!dest.exists());
        assert!(source.exists());
        // 保存済みセッションの無い分岐元でも、ディレクトリだけは用意する。
        let none = ForkFrom {
            session_id: "unknown".into(),
            at: "turn".into(),
        };
        assert!(
            prepare(
                base.path(),
                "admin",
                "new",
                Some(ForkSource {
                    fork: &none,
                    conversation: "src",
                    owner: "admin",
                })
            )
            .unwrap()
            .is_dir()
        );
    }
}
