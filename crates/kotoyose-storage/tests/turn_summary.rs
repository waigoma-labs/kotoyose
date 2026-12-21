//! ターン要約の保存・埋め戻し・ページ切り出し・合計を、メモリと PostgreSQL で同じ期待値で確かめる。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行する。
use chrono::{DateTime, Duration, TimeZone, Utc};
use kotoyose_storage::*;
use serde_json::{Value, json};

async fn each_backend(test: impl AsyncFn(SessionRepository, Option<sqlx::PgPool>, String)) {
    let prefix = format!("t{}", uuid::Uuid::new_v4().simple());
    test(SessionRepository::new(StoragePool::memory()), None, prefix).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        // `ALTER TABLE` は、読み取り中の他の試験のトランザクションとロックで衝突する。プロセスで 1 回だけ流す。
        static SCHEMA: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
        SCHEMA
            .get_or_init(|| async { init_schema(&pool).await.unwrap() })
            .await;
        let prefix = format!("t{}", uuid::Uuid::new_v4().simple());
        test(
            SessionRepository::new(pool.clone()),
            Some(pool.clone()),
            prefix.clone(),
        )
        .await;
        sqlx::query("DELETE FROM kotoyose.interactions WHERE conversation_key LIKE $1")
            .bind(format!("{prefix}%"))
            .execute(&pool)
            .await
            .unwrap();
    }
}

fn t0() -> DateTime<Utc> {
    static BASE: std::sync::OnceLock<DateTime<Utc>> = std::sync::OnceLock::new();
    *BASE.get_or_init(|| {
        let now = Utc::now() - Duration::hours(1);
        Utc.timestamp_opt(now.timestamp(), 0).unwrap()
    })
}

fn all() -> SessionSelection<'static> {
    SessionSelection {
        runtime: None,
        provider: None,
        scope: SessionScope::All,
        subagents: SessionSubagents::Include,
    }
}

async fn received(repo: &SessionRepository, key: &str, at: i64, metadata: Value) -> i64 {
    repo.record_received(InteractionRecord {
        conversation_key: Some(key.into()),
        received_at: t0() + Duration::seconds(at),
        prompt: format!("prompt {at}"),
        model: "model".into(),
        metadata,
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn event(repo: &SessionRepository, id: i64, seq: i32, kind: &str, payload: Value) {
    repo.append_event(InteractionEventRow {
        id: 0,
        interaction_id: id,
        seq,
        ts: t0() + Duration::seconds(i64::from(seq) + 1),
        kind: kind.into(),
        tool_name: None,
        summary: None,
        payload: Some(payload),
    })
    .await
    .unwrap();
}

fn tool_call(id: &str) -> Value {
    json!({"type":"tool_call","id":id,"name":"Read","kind":"read","title":"Read","status":"running"})
}

fn usage(prompt: u64, completion: u64, read: u64) -> Value {
    json!({"type":"usage","prompt_tokens":prompt,"completion_tokens":completion,
           "cache_read_tokens":read,"cache_write_tokens":0,"cost_usd":null,
           "context_tokens":1000,"context_window":200000})
}

/// 2 回の tool_call と 1 回の usage を持つターンを作る。
async fn turn_with_events(repo: &SessionRepository, key: &str, at: i64, metadata: Value) -> i64 {
    let id = received(repo, key, at, metadata).await;
    event(repo, id, 0, "tool_call", tool_call("a")).await;
    event(
        repo,
        id,
        1,
        "text_delta",
        json!({"type":"text_delta","text":"hello"}),
    )
    .await;
    event(repo, id, 2, "tool_call", tool_call("b")).await;
    event(repo, id, 3, "usage", usage(100, 20, 30)).await;
    id
}

async fn row(repo: &SessionRepository, key: &str, id: i64) -> InteractionRecord {
    repo.get_session_detail(key, None, None, None)
        .await
        .unwrap()
        .unwrap()
        .interactions
        .into_iter()
        .find(|row| row.id == id)
        .unwrap()
}

fn summary_json(row: &InteractionRecord) -> Value {
    serde_json::to_value(row.turn_summary.as_ref().expect("turn_summary")).unwrap()
}

/// 取り込み行は終了状態で要約が無い。旧版が書いた行と同じ状態になる。その id を返す。
async fn legacy_turn(repo: &SessionRepository, key: &str, at: i64, tokens: i64) -> i64 {
    let turn = ImportedTurn {
        source_kind: "claude".into(),
        session_id: format!("{key}-session"),
        turn_index: at as usize,
        prompt: format!("legacy {at}"),
        response: "answer".into(),
        model: "model".into(),
        session_title: None,
        received_at: t0() + Duration::seconds(at),
        completed_at: t0() + Duration::seconds(at + 1),
        tokens_in: Some(tokens),
        tokens_out: Some(1),
        is_subagent: false,
        launcher: None,
    };
    repo.record_imports(
        "host",
        vec![SessionImport {
            key: key.into(),
            legacy: false,
            turn,
        }],
    )
    .await
    .unwrap();
    let prompt = format!("legacy {at}");
    repo.get_session_detail(key, None, None, None)
        .await
        .unwrap()
        .unwrap()
        .interactions
        .into_iter()
        .find(|row| row.prompt == prompt)
        .unwrap()
        .id
}

#[tokio::test]
async fn every_completion_path_saves_the_summary() {
    each_backend(async |repo, _pool, prefix| {
        let breakdown =
            json!({"system_prompt_tokens":1,"skills_tokens":2,"sandbox_tokens":3,"mcp_servers":[]});
        let key = format!("{prefix}-paths");
        let meta = json!({"context_breakdown": breakdown});

        // record_completed: 行のトークン数が先、usage イベントが後。指標は計算しない。
        let completed = turn_with_events(&repo, &key, 0, meta.clone()).await;
        assert!(
            repo.record_completed(completed, "ok", Some(5), Some(7))
                .await
                .unwrap()
        );
        let saved = row(&repo, &key, completed).await;
        assert!(saved.metrics.is_none());
        assert_eq!(
            summary_json(&saved),
            json!({"v":1,"steps":2,
                   "usage":{"prompt_tokens":100,"completion_tokens":20,"cache_read_tokens":30,
                            "cache_write_tokens":0,"context_tokens":1000,"context_window":200000},
                   "context_breakdown": breakdown})
        );

        // record_completed_with_runtime も同じ。
        let with_runtime = turn_with_events(&repo, &key, 1, json!({})).await;
        repo.record_completed_with_runtime(with_runtime, "ok", None, None, Some("rt"))
            .await
            .unwrap();
        let saved = row(&repo, &key, with_runtime).await;
        assert_eq!(saved.runtime_session_id.as_deref(), Some("rt"));
        assert_eq!(summary_json(&saved)["steps"], 2);
        assert_eq!(summary_json(&saved)["context_breakdown"], Value::Null);

        // ライブ完了は指標も保存する。要約は同じ。
        let live = turn_with_events(&repo, &key, 2, json!({})).await;
        let metrics = repo
            .record_live_completion(live, "ok", Some(1), Some(2), None)
            .await
            .unwrap();
        assert!(metrics.is_some());
        let saved = row(&repo, &key, live).await;
        assert!(saved.metrics.is_some());
        assert_eq!(summary_json(&saved)["steps"], 2);

        // 失敗・キャンセル。トークン数が行に無くても、イベントから steps と usage が出る。
        let failed = turn_with_events(&repo, &key, 3, json!({})).await;
        repo.record_failed(failed, "boom").await.unwrap();
        assert_eq!(summary_json(&row(&repo, &key, failed).await)["steps"], 2);
        let failed_at = turn_with_events(&repo, &key, 4, json!({})).await;
        repo.record_failed_at(failed_at, "cancelled", Utc::now())
            .await
            .unwrap();
        let saved = row(&repo, &key, failed_at).await;
        assert_eq!(saved.status, "failed");
        assert_eq!(summary_json(&saved)["usage"]["prompt_tokens"], 100);

        // 再起動で打ち切られた行。`fail_stale_in_progress` は時刻だけで対象を決めるので、他の試験の行が
        // 入らないよう、この試験だけが使う遠い過去の時刻に置き、その直後を境にする。
        let long_ago = Utc.with_ymd_and_hms(2001, 1, 1, 0, 0, 0).unwrap()
            + Duration::seconds((uuid::Uuid::new_v4().as_u128() % 1_000_000) as i64);
        let stale = repo
            .record_received(InteractionRecord {
                conversation_key: Some(key.clone()),
                received_at: long_ago,
                prompt: "stale".into(),
                model: "model".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        for (seq, (kind, payload)) in [("tool_call", tool_call("a")), ("tool_call", tool_call("b"))]
            .into_iter()
            .enumerate()
        {
            repo.append_event(InteractionEventRow {
                id: 0,
                interaction_id: stale,
                seq: seq as i32,
                ts: long_ago + Duration::seconds(1),
                kind: kind.into(),
                tool_name: None,
                summary: None,
                payload: Some(payload),
            })
            .await
            .unwrap();
        }
        // 他の試験が先に同じ行を失敗にしていても (件数は 0 以上)、行の結果は同じ。
        repo.fail_stale_in_progress(long_ago + Duration::milliseconds(1), RESTART_REASON)
            .await
            .unwrap();
        assert_eq!(row(&repo, &key, stale).await.status, "failed");
        assert_eq!(summary_json(&row(&repo, &key, stale).await)["steps"], 2);

        // イベントが無いターンも、steps 0 の要約を持つ (未知ではなく 0 と分かる)。
        let quiet = received(&repo, &key, 6, json!({})).await;
        repo.record_completed(quiet, "ok", Some(3), Some(4))
            .await
            .unwrap();
        assert_eq!(
            summary_json(&row(&repo, &key, quiet).await),
            json!({"v":1,"steps":0,"usage":{"prompt_tokens":3,"completion_tokens":4},
                   "context_breakdown":null})
        );
    })
    .await;
}

#[tokio::test]
async fn totals_backfill_old_rows_in_one_pass_and_write_them_back() {
    each_backend(async |repo, pool, prefix| {
        let key = format!("{prefix}-backfill");
        // 旧版の行: 終了状態で要約が無い。1 件目だけ、イベントが残っている。
        let with_events = legacy_turn(&repo, &key, 0, 40).await;
        event(&repo, with_events, 0, "tool_call", tool_call("a")).await;
        event(
            &repo,
            with_events,
            1,
            "text_delta",
            json!({"type":"text_delta","text":"x"}),
        )
        .await;
        event(&repo, with_events, 2, "tool_call", tool_call("b")).await;
        event(&repo, with_events, 3, "usage", usage(100, 20, 30)).await;
        let without_events = legacy_turn(&repo, &key, 1, 40).await;
        let running = received(&repo, &key, 2, json!({})).await;
        event(&repo, running, 0, "tool_call", tool_call("r")).await;
        let stored = async |id: i64| -> Option<Value> {
            sqlx::query_scalar("SELECT turn_summary FROM kotoyose.interactions WHERE id=$1")
                .bind(id)
                .fetch_one(pool.as_ref().unwrap())
                .await
                .unwrap()
        };
        let before = repo.session_detail(&key, all()).await.unwrap().unwrap();
        assert!(
            before
                .interactions
                .iter()
                .all(|row| row.turn_summary.is_none())
        );

        let page = page_of(&repo, &key, all(), None, None).await.unwrap();
        // 進行中のターンは合計に入らず、要約も作らない。終了状態の 2 行だけが埋まる。
        let by_id = |id: i64| page.turns.iter().find(|row| row.id == id).unwrap();
        assert_eq!(by_id(running).status, "in_progress");
        assert!(by_id(running).turn_summary.is_none());
        assert_eq!(
            summary_json(by_id(with_events)),
            json!({"v":1,"steps":2,
                   "usage":{"prompt_tokens":100,"completion_tokens":20,"cache_read_tokens":30,
                            "cache_write_tokens":0,"context_tokens":1000,"context_window":200000},
                   "context_breakdown":null})
        );
        assert_eq!(
            summary_json(by_id(without_events)),
            json!({"v":1,"steps":0,"usage":{"prompt_tokens":40,"completion_tokens":1},
                   "context_breakdown":null})
        );
        let totals = serde_json::to_value(&page.totals).unwrap();
        assert_eq!(totals["turns"], 2);
        assert_eq!(totals["steps"], 2);
        assert_eq!(totals["total_tokens"], 100 + 20 + 30 + 40 + 1);
        assert_eq!(totals["cache_read_sum"], 30);

        // 書き戻されている。次回の読み出しは要約付きの行を返す。進行中の行は NULL のまま。
        let after = repo.session_detail(&key, all()).await.unwrap().unwrap();
        let summarized = |id: i64| after.interactions.iter().find(|r| r.id == id).unwrap();
        assert_eq!(summary_json(summarized(with_events))["steps"], 2);
        assert!(summarized(running).turn_summary.is_none());
        if pool.is_some() {
            assert_eq!(stored(with_events).await.unwrap()["steps"], 2);
            assert_eq!(stored(without_events).await.unwrap()["steps"], 0);
            assert!(stored(running).await.is_none());
        }

        // 要約が先に保存されている行は、埋め戻しで上書きしない。
        if pool.is_some() {
            event(&repo, with_events, 4, "tool_call", tool_call("late")).await;
            let again = page_of(&repo, &key, all(), None, None).await.unwrap();
            assert_eq!(
                summary_json(again.turns.iter().find(|r| r.id == with_events).unwrap())["steps"],
                2
            );
        }
    })
    .await;
}

#[tokio::test]
async fn a_malformed_stored_summary_is_rebuilt_instead_of_failing_the_read() {
    each_backend(async |repo, pool, prefix| {
        // メモリには壊れた値を入れる手段が無い。
        let Some(pool) = pool else {
            return;
        };
        let key = format!("{prefix}-malformed");
        let id = legacy_turn(&repo, &key, 0, 10).await;
        sqlx::query(
            "UPDATE kotoyose.interactions SET turn_summary='\"garbage\"'::jsonb WHERE id=$1",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        let detail = repo.session_detail(&key, all()).await.unwrap().unwrap();
        assert!(detail.interactions[0].turn_summary.is_none());
        let page = page_of(&repo, &key, all(), None, None).await.unwrap();
        assert_eq!(summary_json(&page.turns[0])["usage"]["prompt_tokens"], 10);
    })
    .await;
}

async fn conversation(repo: &SessionRepository, key: &str, count: i64) -> Vec<i64> {
    let mut ids = Vec::new();
    for at in 0..count {
        let id = received(repo, key, at, json!({})).await;
        event(repo, id, 0, "tool_call", tool_call("x")).await;
        event(repo, id, 1, "usage", usage(10 * (at as u64 + 1), 1, 0)).await;
        repo.record_completed(id, "ok", None, None).await.unwrap();
        ids.push(id);
    }
    ids
}

async fn page_of(
    repo: &SessionRepository,
    key: &str,
    selection: SessionSelection<'_>,
    limit: Option<usize>,
    before: Option<i64>,
) -> Option<SessionDetailPage> {
    match repo
        .session_detail_page(key, selection, DetailPageRequest { limit, before })
        .await
        .unwrap()
    {
        DetailPage::Page(page) => Some(*page),
        DetailPage::Empty | DetailPage::UnknownCursor => None,
    }
}

fn ids(page: &SessionDetailPage) -> Vec<i64> {
    page.turns.iter().map(|row| row.id).collect()
}

#[tokio::test]
async fn pages_slice_the_ordered_rows_before_the_cursor() {
    each_backend(async |repo, _pool, prefix| {
        let key = format!("{prefix}-pages");
        let all_ids = conversation(&repo, &key, 5).await;

        // limit なしは全件。互換のため has_older は false で first_turn も付かない。
        let full = page_of(&repo, &key, all(), None, None).await.unwrap();
        assert_eq!(ids(&full), all_ids);
        assert!(!full.has_older && full.older_cursor.is_none() && full.first_turn.is_none());
        assert_eq!(full.turn_total, 5);
        let plain = repo.session_detail(&key, all()).await.unwrap().unwrap();
        assert_eq!(
            plain.interactions.iter().map(|r| r.id).collect::<Vec<_>>(),
            all_ids
        );

        // 最新側の 2 件。古い順のまま、手前があるので cursor と first_turn が付く。
        let latest = page_of(&repo, &key, all(), Some(2), None).await.unwrap();
        assert_eq!(ids(&latest), all_ids[3..]);
        assert!(latest.has_older);
        assert_eq!(latest.older_cursor, Some(all_ids[3]));
        assert_eq!(latest.turn_total, 5);
        assert_eq!(latest.first_turn.as_ref().map(|r| r.id), Some(all_ids[0]));
        // 合計はページに関わらず全体 (5 ターン)。
        let totals = serde_json::to_value(&latest.totals).unwrap();
        assert_eq!(totals["turns"], 5);
        assert_eq!(totals["steps"], 5);
        assert_eq!(totals["prompt_tokens"], 10 + 20 + 30 + 40 + 50);

        // cursor を渡して古い側へ進む。
        let middle = page_of(&repo, &key, all(), Some(2), latest.older_cursor)
            .await
            .unwrap();
        assert_eq!(ids(&middle), all_ids[1..3]);
        assert!(middle.has_older);
        assert_eq!(middle.older_cursor, Some(all_ids[1]));
        let oldest = page_of(&repo, &key, all(), Some(2), middle.older_cursor)
            .await
            .unwrap();
        assert_eq!(ids(&oldest), all_ids[..1]);
        assert!(!oldest.has_older);
        assert!(oldest.older_cursor.is_none() && oldest.first_turn.is_none());
        assert_eq!(oldest.turn_total, 5);

        // limit が全件より大きい / ちょうど。
        let exact = page_of(&repo, &key, all(), Some(5), None).await.unwrap();
        assert_eq!(ids(&exact), all_ids);
        assert!(!exact.has_older);
        let over = page_of(&repo, &key, all(), Some(200), None).await.unwrap();
        assert!(!over.has_older);

        // before だけ (limit なし) は、その手前をすべて返す。
        let before_only = page_of(&repo, &key, all(), None, Some(all_ids[3]))
            .await
            .unwrap();
        assert_eq!(ids(&before_only), all_ids[..3]);
        assert!(!before_only.has_older);

        // 先頭のターンを cursor にすると空のページ。
        let none = page_of(&repo, &key, all(), Some(2), Some(all_ids[0]))
            .await
            .unwrap();
        assert!(none.turns.is_empty() && !none.has_older && none.older_cursor.is_none());
    })
    .await;
}

#[tokio::test]
async fn an_unknown_or_foreign_cursor_is_rejected() {
    each_backend(async |repo, _pool, prefix| {
        let key = format!("{prefix}-cursor");
        let other = format!("{prefix}-other");
        let own = conversation(&repo, &key, 2).await;
        let foreign = conversation(&repo, &other, 1).await;
        for before in [foreign[0], i64::MAX] {
            assert!(matches!(
                repo.session_detail_page(
                    &key,
                    all(),
                    DetailPageRequest {
                        limit: Some(1),
                        before: Some(before)
                    }
                )
                .await
                .unwrap(),
                DetailPage::UnknownCursor
            ));
        }
        // 論理削除された行を指す cursor も見つからない。
        repo.delete_session_selection(&other, all()).await.unwrap();
        assert!(matches!(
            repo.session_detail_page(
                &other,
                all(),
                DetailPageRequest {
                    limit: Some(1),
                    before: Some(foreign[0])
                }
            )
            .await
            .unwrap(),
            DetailPage::UnknownCursor
        ));
        // 会話が無ければ cursor なしは空、あれば cursor 付きは不明。
        assert!(matches!(
            repo.session_detail_page(&other, all(), DetailPageRequest::default())
                .await
                .unwrap(),
            DetailPage::Empty
        ));
        assert!(
            page_of(&repo, &key, all(), Some(1), Some(own[1]))
                .await
                .is_some()
        );
    })
    .await;
}

#[tokio::test]
async fn totals_count_finished_turns_of_the_same_selection_as_the_page() {
    each_backend(async |repo, _pool, prefix| {
        let key = format!("{prefix}-selection");
        let put = |at: i64, provider: &'static str, runtime: &'static str, metadata: Value| {
            let repo = repo.clone();
            let key = key.clone();
            async move {
                let id = repo
                    .record_received(InteractionRecord {
                        conversation_key: Some(key),
                        received_at: t0() + Duration::seconds(at),
                        provider: Some(provider.into()),
                        runtime_session_id: Some(runtime.into()),
                        model: "model".into(),
                        prompt: format!("p{at}"),
                        metadata,
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                event(&repo, id, 0, "tool_call", tool_call("x")).await;
                event(&repo, id, 1, "usage", usage(100, 10, 0)).await;
                id
            }
        };
        let claude1 = put(0, "claude", "rt-claude", json!({})).await;
        let codex = put(1, "codex", "rt-codex", json!({})).await;
        let subagent = put(2, "claude", "rt-claude", json!({"is_subagent": true})).await;
        let claude2 = put(3, "claude", "rt-claude", json!({})).await;
        for id in [claude1, codex, subagent] {
            repo.record_completed(id, "ok", None, None).await.unwrap();
        }
        // claude2 は進行中のまま。

        let claude = |subagents| SessionSelection {
            runtime: Some("rt-claude"),
            provider: Some("claude"),
            scope: SessionScope::All,
            subagents,
        };
        // サブエージェント込み: 終了状態の 2 ターン (claude1 と subagent) だけが合計に入る。
        let with = page_of(
            &repo,
            &key,
            claude(SessionSubagents::Include),
            Some(2),
            None,
        )
        .await
        .unwrap();
        assert_eq!(ids(&with), vec![subagent, claude2]);
        assert_eq!(with.turn_total, 3);
        let totals = serde_json::to_value(&with.totals).unwrap();
        assert_eq!(
            (totals["turns"].clone(), totals["steps"].clone()),
            (json!(2), json!(2))
        );
        assert_eq!(totals["prompt_tokens"], 200);
        assert_eq!(with.first_turn.as_ref().map(|row| row.id), Some(claude1));
        assert!(counts_in_totals(&with.turns[0]) && !counts_in_totals(&with.turns[1]));

        // サブエージェントを除くと、ページも合計も 1 ターン減る。
        let without = page_of(
            &repo,
            &key,
            claude(SessionSubagents::Exclude),
            Some(5),
            None,
        )
        .await
        .unwrap();
        assert_eq!(ids(&without), vec![claude1, claude2]);
        assert_eq!(without.turn_total, 2);
        assert_eq!(serde_json::to_value(&without.totals).unwrap()["turns"], 1);

        // provider だけを指定した選択でも、ページの全件と合計の対象は一致する。
        let codex_only = page_of(
            &repo,
            &key,
            SessionSelection {
                runtime: None,
                provider: Some("codex"),
                scope: SessionScope::All,
                subagents: SessionSubagents::Exclude,
            },
            Some(1),
            None,
        )
        .await
        .unwrap();
        assert_eq!(ids(&codex_only), vec![codex]);
        assert_eq!(codex_only.turn_total, 1);
        assert_eq!(
            serde_json::to_value(&codex_only.totals).unwrap()["prompt_tokens"],
            100
        );
    })
    .await;
}

fn ids_of(rows: &[InteractionRecord]) -> Vec<i64> {
    rows.iter().map(|row| row.id).collect()
}

#[tokio::test]
async fn the_light_read_selects_the_same_rows_as_the_full_read() {
    // PostgreSQL では本文を読まない軽い行で選択する。全列の `session_detail` と同じ行・同じ要約になる。
    each_backend(async |repo, _pool, prefix| {
        let key = format!("{prefix}-same");
        let long_prompt = format!("{}\nsecond line", "長い".repeat(3000));
        let put = |at: i64,
                   provider: Option<&'static str>,
                   runtime: Option<&'static str>,
                   owner: Option<&'static str>,
                   metadata: Value,
                   prompt: String| {
            let repo = repo.clone();
            let key = key.clone();
            async move {
                let id = repo
                    .record_received(InteractionRecord {
                        conversation_key: Some(key),
                        received_at: t0() + Duration::seconds(at),
                        provider: provider.map(Into::into),
                        runtime_session_id: runtime.map(Into::into),
                        api_key_name: owner.map(Into::into),
                        model: "model".into(),
                        prompt,
                        metadata,
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                repo.record_completed(id, &format!("answer {at}"), Some(1), Some(2))
                    .await
                    .unwrap();
                id
            }
        };
        // provider / runtime が欠けた行は、同じ会話の最後の値で補われる。
        let _rows = [
            put(
                0,
                Some("claude"),
                Some("rt-a"),
                Some("o1"),
                json!({}),
                long_prompt.clone(),
            )
            .await,
            put(
                1,
                None,
                None,
                Some("o1"),
                json!({"is_subagent": true}),
                "sub".into(),
            )
            .await,
            put(
                2,
                Some("codex"),
                Some("rt-b"),
                Some("o1"),
                json!({}),
                "codex".into(),
            )
            .await,
            put(
                3,
                None,
                Some("rt-a"),
                Some("o2"),
                json!({"agent_origin": "subagent"}),
                "x".into(),
            )
            .await,
            put(
                4,
                Some("claude"),
                None,
                Some("o1"),
                json!({"session_title": "native"}),
                "y".into(),
            )
            .await,
            put(5, None, None, None, json!({}), "anon".into()).await,
        ];
        let selections = |subagents| {
            [
                (None, None, SessionScope::All),
                (Some("claude"), None, SessionScope::All),
                (None, Some("rt-a"), SessionScope::All),
                (Some("claude"), Some("rt-a"), SessionScope::All),
                (Some("codex"), Some("rt-b"), SessionScope::Owner(Some("o1"))),
                (None, None, SessionScope::Owner(None)),
                (Some("nobody"), None, SessionScope::All),
            ]
            .map(move |(provider, runtime, scope)| SessionSelection {
                runtime,
                provider,
                scope,
                subagents,
            })
        };
        for subagents in [SessionSubagents::Include, SessionSubagents::Exclude] {
            for selection in selections(subagents) {
                let full = repo
                    .session_detail(&key, selection_copy(&selection))
                    .await
                    .unwrap();
                let page = page_of(&repo, &key, selection_copy(&selection), None, None).await;
                match (full, page) {
                    (None, None) => {}
                    (Some(full), Some(page)) => {
                        assert_eq!(ids_of(&full.interactions), ids_of(&page.turns));
                        assert_eq!(page.turn_total, full.interactions.len());
                        assert_eq!(
                            serde_json::to_value(&full.summary).unwrap(),
                            serde_json::to_value(&page.summary).unwrap()
                        );
                        assert_eq!(full.summary.title, page.summary.title);
                        // ページの行は本文を欠かさない (軽い読み出しの行ではない)。
                        for (a, b) in full.interactions.iter().zip(&page.turns) {
                            assert_eq!((&a.prompt, &a.response), (&b.prompt, &b.response));
                        }
                    }
                    (full, page) => {
                        panic!("selection differs: {} / {}", full.is_some(), page.is_some())
                    }
                }
            }
        }
        // 先頭のターンが手前にあるとき、first_turn は本文を切らない。
        let page = page_of(&repo, &key, all(), Some(2), None).await.unwrap();
        let first = page.first_turn.unwrap();
        assert_eq!(first.prompt, long_prompt);
        assert_eq!(first.response.as_deref(), Some("answer 0"));
    })
    .await;
}

fn selection_copy<'a>(selection: &SessionSelection<'a>) -> SessionSelection<'a> {
    SessionSelection {
        runtime: selection.runtime,
        provider: selection.provider,
        scope: selection.scope,
        subagents: selection.subagents,
    }
}

#[tokio::test]
async fn an_older_summary_version_is_recomputed_and_written_back() {
    each_backend(async |repo, pool, prefix| {
        // メモリには古い版の値を入れる手段が無い。
        let Some(pool) = pool else {
            return;
        };
        let key = format!("{prefix}-version");
        let id = turn_with_events(&repo, &key, 0, json!({})).await;
        repo.record_completed(id, "ok", None, None).await.unwrap();
        sqlx::query(
            r#"UPDATE kotoyose.interactions SET turn_summary='{"v":0,"steps":99}' WHERE id=$1"#,
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        let page = page_of(&repo, &key, all(), None, None).await.unwrap();
        assert_eq!(summary_json(&page.turns[0])["v"], 1);
        assert_eq!(summary_json(&page.turns[0])["steps"], 2);
        assert_eq!(serde_json::to_value(&page.totals).unwrap()["steps"], 2);
        let stored: Value =
            sqlx::query_scalar("SELECT turn_summary FROM kotoyose.interactions WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            (stored["v"].clone(), stored["steps"].clone()),
            (json!(1), json!(2))
        );
    })
    .await;
}

#[tokio::test]
async fn backfill_handles_more_rows_than_one_chunk_and_concurrent_callers() {
    each_backend(async |repo, _pool, prefix| {
        let key = format!("{prefix}-many");
        let batch: Vec<SessionImport> = (0..1100)
            .map(|at| SessionImport {
                key: key.clone(),
                legacy: false,
                turn: ImportedTurn {
                    source_kind: "claude".into(),
                    session_id: format!("{key}-session"),
                    turn_index: at,
                    prompt: format!("many {at}"),
                    response: "answer".into(),
                    model: "model".into(),
                    session_title: None,
                    received_at: t0() + Duration::milliseconds(at as i64),
                    completed_at: t0() + Duration::seconds(1),
                    tokens_in: Some(2),
                    tokens_out: Some(1),
                    is_subagent: false,
                    launcher: None,
                },
            })
            .collect();
        repo.record_imports("host", batch).await.unwrap();
        // 同じ会話を同時に開いても、どちらも全行の要約と同じ合計を得る。
        let (a, b) = tokio::join!(
            page_of(&repo, &key, all(), Some(5), None),
            page_of(&repo, &key, all(), Some(5), None)
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        for page in [&a, &b] {
            assert_eq!(page.turn_total, 1100);
            assert!(page.turns.iter().all(|row| row.turn_summary.is_some()));
            let totals = serde_json::to_value(&page.totals).unwrap();
            assert_eq!(totals["turns"], 1100);
            assert_eq!(totals["steps"], 0);
            assert_eq!(totals["total_tokens"], 1100 * 3);
        }
        assert_eq!(
            serde_json::to_value(&a.totals).unwrap(),
            serde_json::to_value(&b.totals).unwrap()
        );
        // 全行が書き戻され、最古の行にも要約がある。
        let oldest = page_of(&repo, &key, all(), Some(5), Some(a.older_cursor.unwrap())).await;
        assert!(
            oldest
                .unwrap()
                .turns
                .iter()
                .all(|row| row.turn_summary.is_some())
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turns_completing_during_the_read_never_make_the_page_disagree_with_itself() {
    // ターンが完了していく最中に読み続ける。1 つのスナップショットで読めていれば、終了状態の行は必ず要約を持ち、
    // 全行を含むページの totals.turns は、返した終了状態の行数と一致する。
    each_backend(async |repo, _pool, prefix| {
        let key = format!("{prefix}-race");
        let mut ids = Vec::new();
        for at in 0..40 {
            let id = received(&repo, &key, at, json!({})).await;
            event(&repo, id, 0, "tool_call", tool_call("a")).await;
            event(&repo, id, 1, "usage", usage(10, 1, 0)).await;
            ids.push(id);
        }
        let completer = {
            let repo = repo.clone();
            tokio::spawn(async move {
                for id in ids {
                    repo.record_completed(id, "ok", None, None).await.unwrap();
                    tokio::task::yield_now().await;
                }
            })
        };
        while !completer.is_finished() {
            for limit in [Some(5), Some(200), None] {
                let page = page_of(&repo, &key, all(), limit, None).await.unwrap();
                for row in page.turns.iter().chain(page.first_turn.iter()) {
                    assert!(
                        row.status == "in_progress" || row.turn_summary.is_some(),
                        "finished turn without a summary (limit {limit:?})"
                    );
                }
                if !page.has_older {
                    let finished = page
                        .turns
                        .iter()
                        .filter(|row| counts_in_totals(row))
                        .count();
                    let totals = serde_json::to_value(&page.totals).unwrap();
                    assert_eq!(totals["turns"], finished, "limit {limit:?}");
                    assert_eq!(totals["steps"], finished, "limit {limit:?}");
                }
            }
        }
        completer.await.unwrap();
    })
    .await;
}
