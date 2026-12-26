//! 会話一覧 (絞り込み・検索・並び・ページ・集計) を、メモリと PostgreSQL で同じ期待値で確かめる。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行する。
use chrono::{DateTime, Duration, TimeZone, Utc};
use kotoyose_storage::*;
use serde_json::{Value, json};

async fn each_backend(test: impl AsyncFn(SessionRepository, String)) {
    let prefix = format!("t{}", uuid::Uuid::new_v4().simple());
    test(SessionRepository::new(StoragePool::memory()), prefix).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        init_schema(&pool).await.unwrap();
        let prefix = format!("t{}", uuid::Uuid::new_v4().simple());
        test(SessionRepository::new(pool.clone()), prefix.clone()).await;
        let like = format!("{prefix}%");
        sqlx::query("DELETE FROM kotoyose.interactions WHERE conversation_key LIKE $1")
            .bind(&like)
            .execute(&pool)
            .await
            .unwrap();
        for table in ["session_titles", "session_settings"] {
            sqlx::query(&format!(
                "DELETE FROM kotoyose.{table} WHERE conversation_key LIKE $1"
            ))
            .bind(&like)
            .execute(&pool)
            .await
            .unwrap();
        }
    }
}

/// 完了時の所要時間が int に収まるよう、現在に近い固定の基準時刻を使う。
fn t0() -> DateTime<Utc> {
    static BASE: std::sync::OnceLock<DateTime<Utc>> = std::sync::OnceLock::new();
    *BASE.get_or_init(|| {
        let now = Utc::now() - Duration::hours(1);
        Utc.timestamp_opt(now.timestamp(), 0).unwrap()
    })
}

#[derive(Default)]
struct Row<'a> {
    key: &'a str,
    at: i64,
    provider: Option<&'a str>,
    runtime: Option<&'a str>,
    claude: Option<&'a str>,
    model: &'a str,
    owner: Option<&'a str>,
    source: Option<&'a str>,
    prompt: &'a str,
    metadata: Value,
}

async fn put(repo: &SessionRepository, row: Row<'_>) -> i64 {
    let id = repo
        .record_received(InteractionRecord {
            conversation_key: Some(row.key.into()),
            received_at: t0() + Duration::seconds(row.at),
            provider: row.provider.map(Into::into),
            runtime_session_id: row.runtime.map(Into::into),
            claude_session_id: row.claude.map(Into::into),
            model: if row.model.is_empty() {
                "plain-model".into()
            } else {
                row.model.into()
            },
            api_key_name: row.owner.map(Into::into),
            source: row.source.map(Into::into),
            prompt: row.prompt.into(),
            metadata: if row.metadata.is_null() {
                json!({})
            } else {
                row.metadata
            },
            ..Default::default()
        })
        .await
        .unwrap();
    // PostgreSQL は完了時にトークンを書くので、メモリと同じく完了させる。
    repo.record_completed(id, "r", Some(3), Some(4))
        .await
        .unwrap();
    id
}

/// 全部の会話キーが prefix で始まる。検索語に prefix を使えば自分の行だけに絞れる。
async fn fixture(repo: &SessionRepository, p: &str) {
    let k = |name: &str| format!("{p}-{name}");
    let owner = format!("{p}-me");
    let bot = format!("{p}-bot");
    // a: provider なしの行と、2 つ目の runtime を持つ行がある会話。
    put(
        repo,
        Row {
            key: &k("a"),
            at: 10,
            provider: Some("claude"),
            runtime: Some("rt-a1"),
            owner: Some(&owner),
            prompt: " \u{3000}\n  First line A\nsecond",
            ..Default::default()
        },
    )
    .await;
    put(
        repo,
        Row {
            key: &k("a"),
            at: 11,
            provider: None,
            runtime: None,
            owner: Some(&owner),
            prompt: &format!("late-{p}"),
            metadata: json!({"session_title": format!("native-{p}")}),
            ..Default::default()
        },
    )
    .await;
    put(
        repo,
        Row {
            key: &k("a"),
            at: 12,
            provider: Some("claude"),
            runtime: Some("rt-a2"),
            owner: Some(&owner),
            prompt: "other",
            model: "model-late",
            ..Default::default()
        },
    )
    .await;
    // import を Console から続けた会話: 先頭は import、後続は admin。
    put(
        repo,
        Row {
            key: &k("imp"),
            at: 20,
            provider: Some("codex"),
            runtime: Some("rt-i"),
            source: Some("import"),
            prompt: "imported",
            metadata: json!({"import_by_tool": true}),
            ..Default::default()
        },
    )
    .await;
    put(
        repo,
        Row {
            key: &k("imp"),
            at: 21,
            provider: Some("codex"),
            runtime: Some("rt-i"),
            owner: Some("admin"),
            source: Some("api"),
            prompt: "continued",
            ..Default::default()
        },
    )
    .await;
    // ツールが始めた取り込み (claude / cursor)。
    put(
        repo,
        Row {
            key: &k("tool"),
            at: 30,
            provider: Some("claude"),
            runtime: Some("rt-t"),
            source: Some("import"),
            prompt: "by tool",
            metadata: json!({"import_by_tool": true}),
            ..Default::default()
        },
    )
    .await;
    put(
        repo,
        Row {
            key: &k("cursor"),
            at: 31,
            provider: Some("cursor"),
            runtime: Some("rt-c"),
            source: Some("import"),
            prompt: "by cursor",
            metadata: json!({"import_by_tool": false}),
            ..Default::default()
        },
    )
    .await;
    put(
        repo,
        Row {
            key: &k("child"),
            at: 32,
            provider: Some("claude"),
            runtime: Some("rt-ch"),
            source: Some("child:alpha"),
            prompt: "child",
            ..Default::default()
        },
    )
    .await;
    put(
        repo,
        Row {
            key: &k("auto"),
            at: 40,
            provider: Some("claude"),
            owner: Some(&bot),
            source: Some("api"),
            prompt: "bot",
            ..Default::default()
        },
    )
    .await;
    put(
        repo,
        Row {
            key: &k("alias"),
            at: 41,
            provider: Some("claude"),
            model: &format!("alias-{p}"),
            prompt: "alias",
            ..Default::default()
        },
    )
    .await;
    // サブエージェント: 通常行 + 子、子だけ。
    put(
        repo,
        Row {
            key: &k("sub"),
            at: 50,
            provider: Some("claude"),
            owner: Some(&owner),
            prompt: "parent turn",
            ..Default::default()
        },
    )
    .await;
    put(repo, Row { key: &k("sub"), at: 51, provider: Some("claude"), owner: Some(&owner), prompt: "child turn", metadata: json!({"agent_origin": "subagent", "parent_conversation_key": "pk", "parent_turn_id": "pt"}), ..Default::default() }).await;
    put(
        repo,
        Row {
            key: &k("subonly"),
            at: 52,
            provider: Some("claude"),
            owner: Some(&owner),
            prompt: "only child",
            metadata: json!({"is_subagent": true, "parent_conversation_key": ""}),
            ..Default::default()
        },
    )
    .await;
    // 削除済み。
    put(
        repo,
        Row {
            key: &k("gone"),
            at: 53,
            provider: Some("claude"),
            owner: Some(&owner),
            prompt: "gone",
            ..Default::default()
        },
    )
    .await;
    repo.delete_session_selection(
        &k("gone"),
        SessionSelection {
            runtime: None,
            provider: None,
            scope: SessionScope::All,
            subagents: SessionSubagents::Include,
        },
    )
    .await
    .unwrap();
    // 別 owner。
    put(
        repo,
        Row {
            key: &k("other"),
            at: 54,
            provider: Some("claude"),
            owner: Some(&format!("{p}-other")),
            prompt: "theirs",
            ..Default::default()
        },
    )
    .await;
    // 題名・プロジェクト・記号の検索。
    put(
        repo,
        Row {
            key: &k("titled"),
            at: 55,
            provider: Some("claude"),
            owner: Some(&owner),
            prompt: "plain",
            ..Default::default()
        },
    )
    .await;
    repo.set_session_title(&k("titled"), Some(&format!("custom-{p}")))
        .await
        .unwrap();
    repo.patch_session_settings(
        &k("titled"),
        &SessionSettingsPatch {
            project: Some(Some(format!("proj-{p}"))),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    put(
        repo,
        Row {
            key: &k("pct"),
            at: 56,
            provider: Some("claude"),
            owner: Some(&owner),
            prompt: "100% sure_thing",
            ..Default::default()
        },
    )
    .await;
    // 先頭の prompt が Unicode の空白だけなら、次の prompt が題名になる。
    for (at, prompt) in [(57, "\u{3000}\u{a0}\n"), (58, "real title")] {
        put(
            repo,
            Row {
                key: &k("blank"),
                at,
                provider: Some("claude"),
                prompt,
                ..Default::default()
            },
        )
        .await;
    }
    // 大文字小文字の並びが C と en_US で逆になる組。
    for key in ["Bz", "az"] {
        put(
            repo,
            Row {
                key: &k(key),
                at: 61,
                provider: Some("claude"),
                prompt: "case",
                ..Default::default()
            },
        )
        .await;
    }
    // runtime_session_id がなく claude_session_id だけを持つ行。
    put(
        repo,
        Row {
            key: &k("cl"),
            at: 62,
            provider: Some("claude"),
            claude: Some("cl-sess"),
            prompt: "legacy",
            ..Default::default()
        },
    )
    .await;
    // 題名: 空白・文字列でない session_title は飛ばす。
    for (at, title) in [(63, json!("   ")), (64, json!(5))] {
        put(
            repo,
            Row {
                key: &k("ttl"),
                at,
                provider: Some("claude"),
                prompt: "fallback prompt",
                metadata: json!({"session_title": title}),
                ..Default::default()
            },
        )
        .await;
    }
    for (at, title) in [(65, json!("good")), (66, json!("  "))] {
        put(
            repo,
            Row {
                key: &k("ttl2"),
                at,
                provider: Some("claude"),
                prompt: "unused",
                metadata: json!({"session_title": title}),
                ..Default::default()
            },
        )
        .await;
    }
    // 同時刻の並び。provider は byte 順。
    put(
        repo,
        Row {
            key: &k("tie-b"),
            at: 60,
            provider: Some("claude"),
            runtime: Some("r"),
            owner: Some(&owner),
            prompt: "tie",
            ..Default::default()
        },
    )
    .await;
    put(
        repo,
        Row {
            key: &k("tie-a"),
            at: 60,
            provider: Some("claude"),
            runtime: Some("r"),
            owner: Some(&owner),
            prompt: "tie",
            ..Default::default()
        },
    )
    .await;
    put(
        repo,
        Row {
            key: &k("tie-a"),
            at: 60,
            provider: Some("codex"),
            runtime: Some("r"),
            owner: Some(&owner),
            prompt: "tie",
            ..Default::default()
        },
    )
    .await;
}

fn own<'a>(page: &'a SessionPage, p: &str) -> Vec<&'a SessionSummary> {
    page.items
        .iter()
        .filter(|s| s.conversation_key.starts_with(p))
        .collect()
}

fn keys(page: &SessionPage, p: &str) -> Vec<String> {
    own(page, p)
        .iter()
        .map(|s| {
            s.conversation_key
                .trim_start_matches(p)
                .trim_start_matches('-')
                .to_owned()
        })
        .collect()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

async fn page(
    repo: &SessionRepository,
    q: &str,
    subagents: bool,
    owner: Option<&str>,
    filter: SessionListFilter,
) -> SessionPage {
    repo.list_session_page(&SessionListQuery {
        limit: 1000,
        offset: 0,
        q: Some(q),
        include_subagents: subagents,
        owner,
        filter,
    })
    .await
    .unwrap()
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

#[tokio::test]
async fn grouping_summary_and_order() {
    each_backend(async |repo, p| {
        fixture(&repo, &p).await;
        let all = page(&repo, &p, false, None, Default::default()).await;
        // subonly と gone は出ない。a は 2 グループ。
        assert_eq!(all.total, 21, "total counts groups");
        let a: Vec<_> = own(&all, &p)
            .into_iter()
            .filter(|s| s.conversation_key == format!("{p}-a"))
            .collect();
        assert_eq!(a.len(), 2);
        // 新しい runtime のグループが先。runtime のない行は最新の runtime (rt-a2) へ寄る。
        assert_eq!(a[0].runtime_session_id.as_deref(), Some("rt-a2"));
        assert_eq!(a[0].provider.as_deref(), Some("claude"));
        assert_eq!(a[0].turn_count, 2);
        assert_eq!(a[0].title.as_deref(), Some(format!("native-{p}").as_str()));
        assert_eq!(a[0].total_tokens_in, 6);
        assert_eq!(a[0].total_tokens_out, 8);
        assert_eq!(a[0].model, "model-late");
        assert_eq!(a[0].owners, vec![format!("{p}-me")]);
        assert_eq!(a[1].runtime_session_id.as_deref(), Some("rt-a1"));
        assert_eq!(a[1].turn_count, 1);
        assert_eq!(a[1].model, "plain-model");
        // Unicode の空白だけの行は飛ばして最初の実文を使う。
        assert_eq!(a[1].title.as_deref(), Some("First line A"));
        // タイトルは最初の空でない行。
        let imp = own(&all, &p)
            .into_iter()
            .find(|s| s.conversation_key.ends_with("-imp"))
            .unwrap();
        assert_eq!(imp.title.as_deref(), Some("imported"));
        let title_of = |name: &str| {
            own(&all, &p)
                .into_iter()
                .find(|s| s.conversation_key.ends_with(name))
                .unwrap()
                .title
                .clone()
        };
        assert_eq!(title_of("-ttl").as_deref(), Some("fallback prompt"));
        assert_eq!(title_of("-ttl2").as_deref(), Some("good"));
        let cl = own(&all, &p)
            .into_iter()
            .find(|s| s.conversation_key.ends_with("-cl"))
            .unwrap();
        assert_eq!(cl.runtime_session_id.as_deref(), Some("cl-sess"));
        let case: Vec<_> = own(&all, &p)
            .into_iter()
            .filter(|s| s.conversation_key.ends_with("z"))
            .map(|s| s.conversation_key.clone())
            .collect();
        assert_eq!(
            case,
            vec![format!("{p}-Bz"), format!("{p}-az")],
            "byte order, not locale"
        );
        let blank = own(&all, &p)
            .into_iter()
            .find(|s| s.conversation_key.ends_with("-blank"))
            .unwrap();
        assert_eq!(blank.title.as_deref(), Some("real title"));
        // 先頭行の owner と source は同じ行から取る。
        assert_eq!(imp.origin_owner, None);
        assert_eq!(imp.origin_source.as_deref(), Some("import"));
        assert_eq!(imp.origin_by_tool, Some(true));
        assert_eq!(imp.owners, vec!["admin".to_owned()]);
        // 同時刻は key、provider の byte 順。
        let ties: Vec<_> = own(&all, &p)
            .into_iter()
            .filter(|s| s.conversation_key.contains("-tie-"))
            .map(|s| (s.conversation_key.clone(), s.provider.clone()))
            .collect();
        assert_eq!(
            ties,
            vec![
                (format!("{p}-tie-a"), Some("claude".into())),
                (format!("{p}-tie-a"), Some("codex".into())),
                (format!("{p}-tie-b"), Some("claude".into())),
            ]
        );
        let times: Vec<_> = all.items.iter().map(|s| s.last_seen_at).collect();
        assert!(times.windows(2).all(|w| w[0] >= w[1]));
        // 詳細 (同じ選択) の要約と、タイトル・委譲・集計が同じ。
        for include in [false, true] {
            let listed = page(&repo, &p, include, None, Default::default()).await;
            for s in own(&listed, &p) {
                let detail = repo
                    .session_detail(
                        &s.conversation_key,
                        SessionSelection {
                            runtime: s.runtime_session_id.as_deref(),
                            provider: s.provider.as_deref(),
                            scope: SessionScope::All,
                            subagents: if include {
                                SessionSubagents::Include
                            } else {
                                SessionSubagents::Exclude
                            },
                        },
                    )
                    .await
                    .unwrap()
                    .unwrap()
                    .summary;
                let key = &s.conversation_key;
                assert_eq!(detail.title, s.title, "{key}");
                assert_eq!(detail.turn_count, s.turn_count, "{key}");
                assert_eq!(detail.model, s.model, "{key}");
                assert_eq!(detail.owners, s.owners, "{key}");
                assert_eq!(detail.origin_owner, s.origin_owner, "{key}");
                assert_eq!(detail.origin_source, s.origin_source, "{key}");
                assert_eq!(detail.origin_by_tool, s.origin_by_tool, "{key}");
                assert_eq!(detail.total_tokens_in, s.total_tokens_in, "{key}");
                assert_eq!(detail.project, s.project, "{key}");
                assert_eq!(
                    detail
                        .delegation
                        .map(|d| (d.parent_conversation_key, d.parent_turn_id)),
                    s.delegation
                        .clone()
                        .map(|d| (d.parent_conversation_key, d.parent_turn_id)),
                    "{key}"
                );
            }
        }
    })
    .await;
}

#[tokio::test]
async fn subagents_owner_and_deleted_rows() {
    each_backend(async |repo, p| {
        fixture(&repo, &p).await;
        let excluded = page(&repo, &p, false, None, Default::default()).await;
        let included = page(&repo, &p, true, None, Default::default()).await;
        let ek = keys(&excluded, &p);
        let ik = keys(&included, &p);
        assert!(!ek.contains(&"subonly".into()) && !ek.contains(&"gone".into()));
        assert!(ik.contains(&"subonly".into()) && !ik.contains(&"gone".into()));
        let sub = |page: &SessionPage| {
            own(page, &p)
                .into_iter()
                .find(|s| s.conversation_key.ends_with("-sub"))
                .cloned()
                .unwrap()
        };
        assert_eq!(sub(&excluded).turn_count, 1);
        assert!(sub(&excluded).delegation.is_none());
        let delegated = sub(&included);
        assert_eq!(delegated.turn_count, 2);
        let d = delegated.delegation.unwrap();
        assert_eq!(d.parent_conversation_key.as_deref(), Some("pk"));
        assert_eq!(d.parent_turn_id.as_deref(), Some("pt"));
        let only = own(&included, &p)
            .into_iter()
            .find(|s| s.conversation_key.ends_with("-subonly"))
            .cloned()
            .unwrap();
        let d = only.delegation.unwrap();
        assert_eq!((d.parent_conversation_key, d.parent_turn_id), (None, None));
        // /v1 は自分の行だけ。
        let mine = page(
            &repo,
            &p,
            false,
            Some(&format!("{p}-other")),
            Default::default(),
        )
        .await;
        assert_eq!(keys(&mine, &p), vec!["other".to_owned()]);
        assert_eq!(mine.total, 1);
    })
    .await;
}

#[tokio::test]
async fn kind_source_and_child_filters() {
    each_backend(async |repo, p| {
        fixture(&repo, &p).await;
        let rules = |kind, source: HistorySource, child: Option<&str>| SessionListFilter {
            kind,
            auto_owners: vec![format!("{p}-bot")],
            auto_aliases: vec![format!("alias-{p}")],
            source,
            child: child.map(Into::into),
            per_project: false,
        };
        let run =
            async |f: SessionListFilter| sorted(keys(&page(&repo, &p, false, None, f).await, &p));
        let auto = run(rules(HistoryKind::Auto, HistorySource::All, None)).await;
        // by_tool、auto_owners のみ、owner なしで alias 一致。admin が混ざる imp は Mine。
        assert_eq!(auto, strs(&["alias", "auto", "tool"]));
        let mine = run(rules(HistoryKind::Mine, HistorySource::All, None)).await;
        assert!(mine.contains(&"imp".to_owned()) && mine.contains(&"a".to_owned()));
        assert!(mine.contains(&"cursor".to_owned()) && mine.contains(&"child".to_owned()));
        assert!(
            !mine
                .iter()
                .any(|k| ["alias", "auto", "tool"].contains(&k.as_str()))
        );
        let all = run(rules(HistoryKind::All, HistorySource::All, None)).await;
        assert_eq!(all.len(), auto.len() + mine.len());
        // Kotoyose は取り込みと child を除く。
        let own_only = run(rules(HistoryKind::All, HistorySource::Kotoyose, None)).await;
        for gone in ["imp", "tool", "cursor", "child"] {
            assert!(!own_only.contains(&gone.to_owned()), "{gone}");
        }
        assert!(own_only.contains(&"a".to_owned()) && own_only.contains(&"auto".to_owned()));
        // 他ツールの取り込みは All のときだけ見える。
        let claude = run(rules(
            HistoryKind::All,
            HistorySource::Tool("claude".into()),
            None,
        ))
        .await;
        assert_eq!(claude, strs(&["child", "tool"]));
        let codex = run(rules(
            HistoryKind::All,
            HistorySource::Tool("codex".into()),
            None,
        ))
        .await;
        assert_eq!(codex, strs(&["imp"]));
        let cursor = run(rules(
            HistoryKind::Mine,
            HistorySource::Tool("cursor".into()),
            None,
        ))
        .await;
        assert_eq!(cursor, strs(&["cursor"]));
        let child = run(rules(HistoryKind::All, HistorySource::All, Some("alpha"))).await;
        assert_eq!(child, strs(&["child"]));
        assert!(
            run(rules(HistoryKind::All, HistorySource::All, Some("beta")))
                .await
                .is_empty()
        );
        // 総数も絞り込み後の件数。
        let counted = page(
            &repo,
            &p,
            false,
            None,
            rules(HistoryKind::Auto, HistorySource::All, None),
        )
        .await;
        assert_eq!(counted.total, 3);
    })
    .await;
}

#[tokio::test]
async fn search_covers_every_row_and_ignores_timestamps() {
    each_backend(async |repo, p| {
        fixture(&repo, &p).await;
        let hits = async |q: &str| {
            sorted(keys(
                &page(&repo, q, true, None, Default::default()).await,
                &p,
            ))
        };
        assert_eq!(
            hits(&format!("late-{p}")).await,
            strs(&["a"]),
            "prompt of a later row"
        );
        assert_eq!(
            hits(&format!("NATIVE-{p}")).await,
            strs(&["a"]),
            "session_title, case-insensitive"
        );
        assert_eq!(hits(&format!("custom-{p}")).await, strs(&["titled"]));
        assert_eq!(hits(&format!("proj-{p}")).await, strs(&["titled"]));
        assert_eq!(
            hits(&format!("{p}-titled")).await,
            strs(&["titled"]),
            "conversation key"
        );
        assert_eq!(hits(&format!("alias-{p}")).await, strs(&["alias"]), "model");
        assert!(hits("rt-a2").await.contains(&"a".to_owned()), "runtime id");
        assert!(hits("CODEX").await.contains(&"imp".to_owned()), "provider");
        assert!(
            hits("cl-sess").await.contains(&"cl".to_owned()),
            "claude_session_id"
        );
        // NUL は無視し、空になれば検索なしと同じ。
        assert_eq!(hits(&format!("{p}\0")).await, hits(&p).await);
        assert!(!hits("\0").await.is_empty());
        // 時刻の文字列には当たらない。
        assert!(
            hits(&t0().format("%Y-%m-%dT%H:%M").to_string())
                .await
                .is_empty()
        );
        // LIKE の記号は文字として扱う。
        assert_eq!(hits("100%").await, strs(&["pct"]));
        assert_eq!(hits("sure_thing").await, strs(&["pct"]));
        assert!(hits("sure%thing").await.is_empty());
        assert!(hits("sure\\").await.is_empty());
        assert!(hits("100_").await.is_empty());
    })
    .await;
}

/// 新しい会話がいくつあっても、各プロジェクトの新しい会話を決めた件数だけ返す。
#[tokio::test]
async fn per_project_counts_the_limit_inside_each_project() {
    each_backend(async |repo, p| {
        let key = |name: &str| format!("{p}-{name}");
        for (at, name) in ["a1", "a2", "b1", "a3", "n1", "n2", "n3"]
            .into_iter()
            .enumerate()
        {
            put(
                &repo,
                Row {
                    key: &key(name),
                    at: at as i64,
                    prompt: &p,
                    ..Default::default()
                },
            )
            .await;
            if !name.starts_with('n') {
                let patch = SessionSettingsPatch {
                    project: Some(Some(key(&name[..1]))),
                    ..Default::default()
                };
                repo.patch_session_settings(&key(name), &patch)
                    .await
                    .unwrap();
            }
        }
        let run = async |limit, offset, q| {
            let filter = SessionListFilter {
                per_project: true,
                ..Default::default()
            };
            let query = SessionListQuery {
                limit,
                offset,
                q,
                include_subagents: false,
                owner: None,
                filter,
            };
            repo.list_session_page(&query).await.unwrap()
        };
        let found = run(2, 0, Some(p.as_str())).await;
        assert_eq!(keys(&found, &p), strs(&["a3", "b1", "a2"]));
        assert_eq!(found.total, 7);
        assert_eq!(keys(&run(2, 2, Some(p.as_str())).await, &p), strs(&["a1"]));
        // 検索しないときも同じ。
        assert_eq!(keys(&run(2, 0, None).await, &p), strs(&["a3", "b1", "a2"]));
    })
    .await;
}

#[tokio::test]
async fn paging_and_facets() {
    each_backend(async |repo, p| {
        fixture(&repo, &p).await;
        let full = page(&repo, &p, false, None, Default::default()).await;
        let query = |limit, offset| SessionListQuery {
            limit,
            offset,
            q: Some(&p),
            include_subagents: false,
            owner: None,
            filter: Default::default(),
        };
        let mut joined = vec![];
        for offset in (0..full.total).step_by(4) {
            let chunk = repo.list_session_page(&query(4, offset)).await.unwrap();
            assert_eq!(chunk.total, full.total);
            joined.extend(
                chunk
                    .items
                    .iter()
                    .map(|s| (s.conversation_key.clone(), s.runtime_session_id.clone())),
            );
        }
        let expected: Vec<_> = full
            .items
            .iter()
            .map(|s| (s.conversation_key.clone(), s.runtime_session_id.clone()))
            .collect();
        assert_eq!(joined, expected);
        let beyond = repo
            .list_session_page(&query(4, full.total + 10))
            .await
            .unwrap();
        assert!(beyond.items.is_empty());
        assert_eq!(beyond.total, full.total);
        // 旧 API も同じ結果を返す。
        let legacy = repo
            .list_sessions(1000, 0, Some(&p), false, None)
            .await
            .unwrap();
        assert_eq!(legacy.len(), full.total);

        let facets = repo.session_facets(false).await.unwrap();
        let mine = |list: &[FacetCount], name: String| {
            list.iter().find(|f| f.name == name).map(|f| f.count)
        };
        // me の会話: a (2 グループ → 1 会話内の 2 件)、sub、titled、pct、tie 3 件。
        assert_eq!(
            mine(&facets.owners, format!("{p}-me")),
            Some(2 + 1 + 1 + 1 + 3)
        );
        assert_eq!(mine(&facets.owners, format!("{p}-bot")), Some(1));
        assert_eq!(mine(&facets.owners, "admin".into()), None);
        assert_eq!(mine(&facets.models, format!("alias-{p}")), Some(1));
        // owner のある会話の model は数えない。
        assert_eq!(mine(&facets.models, "model-late".into()), None);
        assert!(facets.owners.windows(2).all(|w| w[0].name <= w[1].name));
        assert!(facets.models.windows(2).all(|w| w[0].name <= w[1].name));
        let with_sub = repo.session_facets(true).await.unwrap();
        assert_eq!(
            mine(&with_sub.owners, format!("{p}-me")),
            Some(2 + 1 + 1 + 1 + 1 + 3)
        );
    })
    .await;
}

#[tokio::test]
async fn export_filters_before_limiting_and_looks_past_the_maximum_page() {
    each_backend(async |repo, p| {
        let mut ids = Vec::new();
        for n in 0..103 {
            let metadata = match n {
                0 => json!({"is_subagent":true}),
                1 => json!({"agent_origin":"subagent"}),
                _ => json!({}),
            };
            ids.push(
                put(
                    &repo,
                    Row {
                        key: &p,
                        owner: Some(&p),
                        metadata,
                        ..Default::default()
                    },
                )
                .await,
            );
        }
        let page = repo
            .export_page(None, 100, Some(&p), SessionSubagents::Exclude)
            .await
            .unwrap();
        assert!(page.has_more);
        assert_eq!(page.items.len(), 100);
        assert_eq!(page.items[0].id, ids[2]);
        let last = page.items.last().unwrap();
        let cursor = Some((last.completed_at.unwrap(), last.id));
        let next = repo
            .export_page(cursor, 100, Some(&p), SessionSubagents::Exclude)
            .await
            .unwrap();
        assert!(!next.has_more);
        assert_eq!(next.items.len(), 1);
        assert_eq!(next.items[0].id, ids[102]);
        let all = repo.export_interactions(None, 500, Some(&p)).await.unwrap();
        assert_eq!(all.len(), 100);
        assert_eq!(all[0].id, ids[0]);
    })
    .await;
}

#[tokio::test]
async fn history_resolves_missing_ids_within_each_selected_owner() {
    each_backend(async |repo, p| {
        let key = format!("{p}-history");
        for (at, owner, provider, runtime) in [
            (0, Some("one"), None, None),
            (1, Some("two"), None, None),
            (2, Some("one"), Some("claude"), Some("rt1")),
            (3, Some("two"), Some("codex"), Some("rt2")),
            (4, None, Some("claude"), Some("rt1")),
            (5, Some("other"), Some("claude"), Some("rt1")),
        ] {
            put(
                &repo,
                Row {
                    key: &key,
                    at,
                    owner,
                    provider,
                    runtime,
                    ..Default::default()
                },
            )
            .await;
        }
        let allowed = [None, Some("one"), Some("two"), Some("one")];
        let rows = repo
            .session_history(&key, Some("rt1"), Some("claude"), &allowed)
            .await
            .unwrap();
        assert_eq!(
            rows.iter()
                .map(|r| r.api_key_name.as_deref())
                .collect::<Vec<_>>(),
            [Some("one"), Some("one"), None]
        );
        let rows = repo
            .session_history(&key, None, None, &[Some("two")])
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|row| row.api_key_name.as_deref() == Some("two"))
        );
        assert!(
            repo.session_history(&key, None, None, &[])
                .await
                .unwrap()
                .is_empty()
        );
    })
    .await;
}
