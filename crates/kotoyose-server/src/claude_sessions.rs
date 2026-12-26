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

/// 会話の `projects/` の上限。これを超えた会話は永続化せず、その実行は新しいセッションで始める。
const MAX_STORE_BYTES: u64 = 256 * 1024 * 1024;

/// 会話の置き場の用意の結果。
pub(crate) enum Store {
    Ready(PathBuf),
    /// 上限を超えている。置き場を使わず (公開せず) 実行する。
    Full,
}

/// 分岐元の会話と owner。記録に owner が無ければ不明として None (複製しない)。
pub(crate) fn fork_source(
    record: &kotoyose_storage::HandoffRecord,
    fork: &ForkFrom,
) -> Option<(String, String)> {
    (record.fork_from.as_ref() == Some(fork))
        .then(|| record.source_owner.clone())
        .flatten()
        .map(|owner| (record.source_session.clone(), owner))
}

/// 会話のディレクトリを用意する。分岐のときは分岐元のセッションを複製する (分岐元の置き場は公開しない)。
pub(crate) fn prepare(
    base: &Path,
    owner: &str,
    conversation: &str,
    fork: Option<ForkSource<'_>>,
) -> Result<Store, RuntimeError> {
    prepare_with_limit(base, owner, conversation, fork, MAX_STORE_BYTES)
}

fn prepare_with_limit(
    base: &Path,
    owner: &str,
    conversation: &str,
    fork: Option<ForkSource<'_>>,
    limit: u64,
) -> Result<Store, RuntimeError> {
    let dir = session_store::config_dir(base, &component(conversation), &component(owner))?;
    if session_store::projects_exceed(&dir, limit) {
        tracing::warn!(
            "the Claude session store of a conversation is over its size limit; running without it"
        );
        return Ok(Store::Full);
    }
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
    Ok(Store::Ready(dir))
}

/// 会話キーの置き場を全 owner の分消す。会話の削除 (DB) がキー単位で owner を問わないため、揃える。
/// 失敗しても削除自体は成功させ、警告だけ残す。
pub(crate) fn forget(base: &Path, conversation: &str) {
    if let Err(error) = session_store::remove_conversation(base, &component(conversation)) {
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
            artifacts: false,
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
        let a = ready(prepare(base.path(), "admin", "../../etc", None));
        assert!(a.starts_with(base.path()));
        assert_eq!(a.strip_prefix(base.path()).unwrap().components().count(), 2);
        assert_ne!(a, ready(prepare(base.path(), "admin", "other", None)));
        assert_ne!(a, ready(prepare(base.path(), "key", "../../etc", None)));
        assert_eq!(a, ready(prepare(base.path(), "admin", "../../etc", None)));
    }

    #[test]
    fn fork_copies_the_source_session_and_forget_removes_the_directory() {
        let base = tempfile::tempdir().unwrap();
        let source = ready(prepare(base.path(), "admin", "src", None));
        std::fs::create_dir_all(source.join("projects/p")).unwrap();
        std::fs::write(source.join("projects/p/sid.jsonl"), "x").unwrap();
        let fork = ForkFrom {
            session_id: "sid".into(),
            at: Some("turn".into()),
        };
        let dest = ready(prepare(
            base.path(),
            "admin",
            "dst",
            Some(ForkSource {
                fork: &fork,
                conversation: "src",
                owner: "admin",
            }),
        ));
        assert!(dest.join("projects/p/sid.jsonl").is_file());
        forget(base.path(), "dst");
        assert!(!dest.exists());
        assert!(source.exists());
        // 保存済みセッションの無い分岐元でも、ディレクトリだけは用意する。
        let none = ForkFrom {
            session_id: "unknown".into(),
            at: Some("turn".into()),
        };
        assert!(
            ready(prepare(
                base.path(),
                "admin",
                "new",
                Some(ForkSource {
                    fork: &none,
                    conversation: "src",
                    owner: "admin",
                })
            ))
            .is_dir()
        );
    }

    #[test]
    fn forget_removes_every_owners_store_for_the_key() {
        let base = tempfile::tempdir().unwrap();
        let admin = ready(prepare(base.path(), "admin", "same-key", None));
        let other = ready(prepare(base.path(), "api-key", "same-key", None));
        let elsewhere = ready(prepare(base.path(), "admin", "other-key", None));
        forget(base.path(), "same-key");
        assert!(!admin.exists());
        assert!(!other.exists());
        assert!(elsewhere.exists());
    }

    #[test]
    fn an_over_limit_store_is_not_used() {
        let base = tempfile::tempdir().unwrap();
        let dir = ready(prepare(base.path(), "admin", "big", None));
        std::fs::create_dir_all(dir.join("projects/p")).unwrap();
        std::fs::write(dir.join("projects/p/s.jsonl"), vec![0u8; 100]).unwrap();
        assert!(matches!(
            prepare_with_limit(base.path(), "admin", "big", None, 100).unwrap(),
            Store::Ready(_)
        ));
        assert!(matches!(
            prepare_with_limit(base.path(), "admin", "big", None, 99).unwrap(),
            Store::Full
        ));
    }

    #[test]
    fn the_fork_source_needs_a_recorded_owner() {
        let fork = ForkFrom {
            session_id: "sid".into(),
            at: Some("turn".into()),
        };
        let mut record: kotoyose_storage::HandoffRecord =
            serde_json::from_value(serde_json::json!({
                "source_session": "src", "from": "", "to": "", "turns_total": 0,
                "turns_included": 0, "tail": "", "tail_bytes": 0, "origins": [],
                "file": null, "file_reason": null, "cwd": null, "place": "host",
                "created_at": "2026-01-01T00:00:00Z"
            }))
            .unwrap();
        record.fork_from = Some(fork.clone());
        // 記録に owner が無ければ、admin とみなさず複製しない。
        assert_eq!(fork_source(&record, &fork), None);
        record.source_owner = Some("admin".into());
        assert_eq!(
            fork_source(&record, &fork),
            Some(("src".into(), "admin".into()))
        );
        // 記録した分岐と違う分岐は複製しない。
        let other = ForkFrom {
            session_id: "other".into(),
            at: Some("turn".into()),
        };
        assert_eq!(fork_source(&record, &other), None);
    }

    fn ready(store: Result<Store, RuntimeError>) -> PathBuf {
        match store.unwrap() {
            Store::Ready(dir) => dir,
            Store::Full => panic!("unexpected size limit"),
        }
    }
}
