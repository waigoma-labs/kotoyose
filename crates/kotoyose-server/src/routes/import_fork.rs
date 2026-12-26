//! Claude Code から取り込んだ会話を、同じ Claude Code のセッションとして続けられるかの判定。
//! 続けられるなら `--resume <元のセッション> --fork-session` で新しいセッションへ分岐する (元のファイルは書き換えない)。
//! 条件を 1 つでも満たさなければ None を返し、呼び出し側は従来どおり履歴をテキストで引き継ぐ。
use crate::state::AppState;
use kotoyose_domain::{AuthConfig, ConfigV2, Connection, Driver, Placement};
use kotoyose_protocol::rewind::ForkFrom;
use kotoyose_storage::InteractionRecord;
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// 取り込み元のソースの会話キー接頭辞。旧形式 (session id そのもの) の会話は対象外。
pub(super) const KEY_PREFIX: &str = "host:claude:";

/// 取り込んだ transcript から読めた事実。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Transcript {
    pub cwd: Option<String>,
}

/// 判定に使う事実。ファイルや設定の読み取りは呼び出し側が済ませ、この判定は副作用を持たない。
pub(super) struct Facts<'a> {
    pub rows: &'a [InteractionRecord],
    pub driver: Driver,
    pub alias_place: &'a Placement,
    pub connection_place: &'a Placement,
    pub capabilities_allowed: bool,
    pub model_matches: bool,
    pub run_cwd: Option<&'a str>,
    /// CLI が使う設定フォルダの中に、この session の transcript があったか。
    pub transcript: Option<&'a Transcript>,
}

/// 取り込み行がすべて同じ Claude Code のセッションなら、その session id。
pub(super) fn imported_session(rows: &[InteractionRecord]) -> Option<&str> {
    let id = rows.last()?.runtime()?;
    rows.iter()
        .all(|row| {
            row.source.as_deref() == Some("import")
                && row.provider.as_deref() == Some("claude")
                && row.runtime() == Some(id)
        })
        .then_some(id)
}

/// 取り込んだモデル ID (例 `claude-opus-5-5`、日付付きもある) が、alias の指すモデルと同じか。
/// alias の `model` と、モデル参照 (`claude/claude-opus-5-5`) の末尾のどちらかに一致すればよい。
pub(super) fn same_model(alias_model: &str, model_ref: Option<&str>, imported: &str) -> bool {
    let bare = |model: &str| {
        kotoyose_domain::pricing::strip_date(model).unwrap_or_else(|| model.to_owned())
    };
    let imported = bare(imported);
    !imported.is_empty()
        && imported != "unknown"
        && [
            Some(alias_model),
            model_ref.and_then(|r| r.rsplit('/').next()),
        ]
        .into_iter()
        .flatten()
        .any(|candidate| bare(candidate) == imported)
}

fn same_folder(a: &str, b: &str) -> bool {
    let trim = |path: &str| path.trim_end_matches(['/', '\\']).to_owned();
    !a.is_empty() && trim(a) == trim(b)
}

/// 取り込んだ会話を、この実行先で元のセッションから分岐して続けてよいか。
pub(super) fn decide(facts: &Facts<'_>) -> Option<ForkFrom> {
    let session_id = imported_session(facts.rows)?;
    let last = facts.rows.last()?;
    let usable = last.status == "completed"
        && facts.driver == Driver::Claude
        && *facts.alias_place == Placement::Local
        && *facts.connection_place == Placement::Local
        && facts.capabilities_allowed
        && facts.model_matches;
    let transcript_cwd = facts.transcript?.cwd.as_deref()?;
    (usable && same_folder(transcript_cwd, facts.run_cwd?)).then(|| ForkFrom {
        session_id: session_id.to_owned(),
        at: None,
    })
}

/// 実行する CLI が transcript を探す設定フォルダ。別の HOME を使う接続は、取り込み元と同じとは言えず None。
fn config_root(home: Option<&Path>, connection: &Connection) -> Option<PathBuf> {
    match &connection.auth {
        AuthConfig::Subscription {
            config_dir: Some(dir),
            home: None,
        } => Some(PathBuf::from(dir)),
        AuthConfig::Subscription { home: Some(_), .. } => None,
        _ => home.map(|home| home.join(".claude")),
    }
}

fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `<root>/projects/*/<session>.jsonl` を探し、最初に見つかったものの作業フォルダを読む。
/// 読むだけで、書き込まない。symlink は辿らない。
pub(super) fn find_transcript(root: &Path, session_id: &str) -> Option<Transcript> {
    if !valid_session_id(session_id) {
        return None;
    }
    let projects = root.join("projects");
    let mut dirs: Vec<_> = std::fs::read_dir(&projects)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    let file = dirs
        .into_iter()
        .map(|dir| dir.join(format!("{session_id}.jsonl")))
        .find(|path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()))?;
    let reader = std::io::BufReader::new(std::fs::File::open(file).ok()?);
    // 作業フォルダは各行に入っている。先頭の数百行で見つからなければ不明として扱う。
    let cwd = reader
        .lines()
        .take(400)
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(&line).ok())
        .find_map(|value| value["cwd"].as_str().map(str::to_owned));
    Some(Transcript { cwd })
}

/// 送信先 `name` で、取り込み元 `rows` を分岐して続けられるなら、その分岐元。
pub(super) async fn plan(
    state: &AppState,
    config: &ConfigV2,
    name: &str,
    cwd: Option<&str>,
    rows: &[InteractionRecord],
) -> Option<ForkFrom> {
    let session_id = imported_session(rows)?.to_owned();
    let alias = config.aliases.get(name)?;
    let connection = config.connections.get(&alias.connection)?;
    let model_matches = same_model(
        &alias.model,
        kotoyose_domain::alias_model_ref(config, alias).as_deref(),
        &rows.last()?.model,
    );
    let root = config_root(state.import_home.as_deref(), connection)?;
    let transcript = tokio::task::spawn_blocking(move || find_transcript(&root, &session_id))
        .await
        .ok()
        .flatten();
    decide(&Facts {
        rows,
        driver: connection.driver,
        alias_place: &alias.place,
        connection_place: &connection.on,
        capabilities_allowed: connection.data_policy.allows_capabilities(),
        model_matches,
        run_cwd: cwd,
        transcript: transcript.as_ref(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(model: &str) -> InteractionRecord {
        InteractionRecord {
            source: Some("import".into()),
            provider: Some("claude".into()),
            runtime_session_id: Some("sess-1".into()),
            model: model.into(),
            status: "completed".into(),
            ..Default::default()
        }
    }

    struct Case {
        rows: Vec<InteractionRecord>,
        driver: Driver,
        alias_place: Placement,
        connection_place: Placement,
        capabilities_allowed: bool,
        model_matches: bool,
        run_cwd: Option<&'static str>,
        transcript: Option<Transcript>,
    }

    impl Case {
        fn native() -> Self {
            Self {
                rows: vec![row("claude-opus-5-5")],
                driver: Driver::Claude,
                alias_place: Placement::Local,
                connection_place: Placement::Local,
                capabilities_allowed: true,
                model_matches: true,
                run_cwd: Some("/work/app"),
                transcript: Some(Transcript {
                    cwd: Some("/work/app".into()),
                }),
            }
        }

        fn decide(&self) -> Option<ForkFrom> {
            decide(&Facts {
                rows: &self.rows,
                driver: self.driver,
                alias_place: &self.alias_place,
                connection_place: &self.connection_place,
                capabilities_allowed: self.capabilities_allowed,
                model_matches: self.model_matches,
                run_cwd: self.run_cwd,
                transcript: self.transcript.as_ref(),
            })
        }
    }

    #[test]
    fn the_same_driver_folder_and_model_fork_the_whole_session() {
        assert_eq!(
            Case::native().decide(),
            Some(ForkFrom {
                session_id: "sess-1".into(),
                at: None
            })
        );
        let mut slash = Case::native();
        slash.run_cwd = Some("/work/app/");
        assert!(slash.decide().is_some());
    }

    #[test]
    fn any_mismatch_falls_back_to_text() {
        let cases: Vec<(&str, Case)> = vec![
            (
                "folder",
                Case {
                    run_cwd: Some("/work/other"),
                    ..Case::native()
                },
            ),
            (
                "no folder chosen",
                Case {
                    run_cwd: None,
                    ..Case::native()
                },
            ),
            (
                "model",
                Case {
                    model_matches: false,
                    ..Case::native()
                },
            ),
            (
                "codex target",
                Case {
                    driver: Driver::Codex,
                    ..Case::native()
                },
            ),
            (
                "openai target",
                Case {
                    driver: Driver::Openai,
                    ..Case::native()
                },
            ),
            (
                "child target",
                Case {
                    alias_place: Placement::Child("pc".into()),
                    ..Case::native()
                },
            ),
            (
                "isolated alias",
                Case {
                    alias_place: Placement::Isolated,
                    ..Case::native()
                },
            ),
            (
                "child connection",
                Case {
                    connection_place: Placement::Child("pc".into()),
                    ..Case::native()
                },
            ),
            (
                "restricted data policy",
                Case {
                    capabilities_allowed: false,
                    ..Case::native()
                },
            ),
            (
                "transcript missing",
                Case {
                    transcript: None,
                    ..Case::native()
                },
            ),
            (
                "transcript without a folder",
                Case {
                    transcript: Some(Transcript { cwd: None }),
                    ..Case::native()
                },
            ),
            (
                "transcript in another folder",
                Case {
                    transcript: Some(Transcript {
                        cwd: Some("/elsewhere".into()),
                    }),
                    ..Case::native()
                },
            ),
            (
                "no turns",
                Case {
                    rows: vec![],
                    ..Case::native()
                },
            ),
        ];
        for (name, case) in cases {
            assert_eq!(case.decide(), None, "{name}");
        }
    }

    #[test]
    fn only_a_single_claude_import_qualifies() {
        let mut codex = row("gpt-6");
        codex.provider = Some("codex".into());
        let mut own = row("claude-opus-5-5");
        own.source = None;
        let mut other_session = row("claude-opus-5-5");
        other_session.runtime_session_id = Some("sess-2".into());
        let mut running = row("claude-opus-5-5");
        running.status = "in_progress".into();
        for (name, rows) in [
            ("codex import", vec![codex]),
            ("kotoyose run", vec![own]),
            ("two sessions", vec![row("claude-opus-5-5"), other_session]),
            ("unfinished last turn", vec![running]),
        ] {
            assert_eq!(
                Case {
                    rows,
                    ..Case::native()
                }
                .decide(),
                None,
                "{name}"
            );
        }
    }

    #[test]
    fn model_ids_match_by_alias_model_or_reference_ignoring_dates() {
        assert!(same_model(
            "claude-opus-5-5",
            Some("claude/claude-opus-5-5"),
            "claude-opus-5-5"
        ));
        assert!(same_model(
            "claude-haiku-4-5",
            None,
            "claude-haiku-4-5-20251001"
        ));
        assert!(same_model(
            "opus",
            Some("claude/claude-opus-5-5"),
            "claude-opus-5-5"
        ));
        assert!(!same_model(
            "claude-sonnet-5-5",
            Some("claude/claude-sonnet-5-5"),
            "claude-opus-5-5"
        ));
        assert!(!same_model("claude-opus-5-5", None, "unknown"));
        assert!(!same_model("claude-opus-5-5", None, ""));
    }

    #[test]
    fn config_root_follows_the_connection_that_runs_the_cli() {
        let connection = |auth| Connection {
            driver: Driver::Claude,
            auth,
            on: Placement::Local,
            provider: None,
            data_policy: kotoyose_domain::DataPolicy::TrainingAllowed,
            show_quota: false,
            artifacts: false,
            env: Default::default(),
        };
        let home = Path::new("/srv/u");
        let sub = |config_dir: Option<&str>, home: Option<&str>| AuthConfig::Subscription {
            config_dir: config_dir.map(Into::into),
            home: home.map(Into::into),
        };
        assert_eq!(
            config_root(Some(home), &connection(sub(None, None))),
            Some(PathBuf::from("/srv/u/.claude"))
        );
        assert_eq!(
            config_root(Some(home), &connection(sub(Some("/acct"), None))),
            Some(PathBuf::from("/acct"))
        );
        assert_eq!(
            config_root(Some(home), &connection(sub(None, Some("/h")))),
            None
        );
        assert_eq!(config_root(None, &connection(sub(None, None))), None);
    }

    #[test]
    fn the_transcript_is_found_by_session_id_and_only_read() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("projects/-work-app");
        std::fs::create_dir_all(&project).unwrap();
        let body = "{\"type\":\"summary\"}\n{\"type\":\"user\",\"cwd\":\"/work/app\"}\n";
        std::fs::write(project.join("sess-1.jsonl"), body).unwrap();
        assert_eq!(
            find_transcript(root.path(), "sess-1"),
            Some(Transcript {
                cwd: Some("/work/app".into())
            })
        );
        assert_eq!(
            std::fs::read_to_string(project.join("sess-1.jsonl")).unwrap(),
            body
        );
        assert_eq!(find_transcript(root.path(), "sess-2"), None);
        assert_eq!(find_transcript(root.path(), "../sess-1"), None);
        std::fs::write(project.join("bare.jsonl"), "{}\n").unwrap();
        assert_eq!(
            find_transcript(root.path(), "bare"),
            Some(Transcript { cwd: None })
        );
    }
}
