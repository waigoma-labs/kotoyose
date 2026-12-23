//! 自動タイトル (`session_auto_titles`) の保存・優先順位・検索・削除と `first_eligible_turn` を、
//! メモリと PostgreSQL で同じ期待値で確かめる。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行する。
use chrono::{DateTime, Duration, TimeZone, Utc};
use kotoyose_storage::*;
use serde_json::{Value, json};

/// スキーマの初期化は 1 度だけ。並列のテストが ALTER TABLE を同時に流すと、
/// 競合テストが握っている行ロックとデッドロックするため。
async fn pg_pool(url: &str) -> sqlx::PgPool {
    static SCHEMA: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    let pool = sqlx::PgPool::connect(url).await.unwrap();
    SCHEMA
        .get_or_init(|| async { init_schema(&pool).await.unwrap() })
        .await;
    pool
}

async fn each_backend(test: impl AsyncFn(SessionRepository, String)) {
    let prefix = format!("a{}", uuid::Uuid::new_v4().simple());
    test(SessionRepository::new(StoragePool::memory()), prefix).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = pg_pool(&url).await;
        let prefix = format!("a{}", uuid::Uuid::new_v4().simple());
        test(SessionRepository::new(pool.clone()), prefix.clone()).await;
        cleanup(&pool, &prefix).await;
    }
}

async fn cleanup(pool: &sqlx::PgPool, prefix: &str) {
    let like = format!("{prefix}%");
    sqlx::query("DELETE FROM kotoyose.interactions WHERE conversation_key LIKE $1")
        .bind(&like)
        .execute(pool)
        .await
        .unwrap();
    for table in ["session_titles", "session_auto_titles"] {
        sqlx::query(&format!(
            "DELETE FROM kotoyose.{table} WHERE conversation_key LIKE $1"
        ))
        .bind(&like)
        .execute(pool)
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

#[derive(Default)]
struct Row<'a> {
    key: &'a str,
    at: i64,
    owner: Option<&'a str>,
    runtime: Option<&'a str>,
    prompt: &'a str,
    metadata: Value,
    /// None は完了させない (in_progress)。
    response: Option<&'a str>,
    fail: bool,
}

async fn put(repo: &SessionRepository, row: Row<'_>) -> i64 {
    let id = repo
        .record_received(InteractionRecord {
            conversation_key: Some(row.key.into()),
            received_at: t0() + Duration::seconds(row.at),
            // 行ごとに別の runtime にして、論理削除の選択が 1 行だけに効くようにする。
            runtime_session_id: Some(row.runtime.map_or_else(
                || format!("rt-{}", uuid::Uuid::new_v4().simple()),
                Into::into,
            )),
            model: "m".into(),
            api_key_name: row.owner.map(Into::into),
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
    if row.fail {
        repo.record_failed(id, "boom").await.unwrap();
    } else if let Some(response) = row.response {
        repo.record_completed(id, response, Some(1), Some(1))
            .await
            .unwrap();
    }
    id
}

async fn simple(repo: &SessionRepository, key: &str, prompt: &str) -> i64 {
    put(
        repo,
        Row {
            key,
            at: 1,
            owner: Some("admin"),
            prompt,
            response: Some("answer"),
            ..Default::default()
        },
    )
    .await
}

async fn summary(repo: &SessionRepository, key: &str) -> SessionSummary {
    repo.get_session_detail(key, None, None, Some("admin"))
        .await
        .unwrap()
        .unwrap()
        .summary
}

async fn listed(repo: &SessionRepository, q: &str) -> Vec<SessionSummary> {
    repo.list_sessions(100, 0, Some(q), true, None)
        .await
        .unwrap()
}

#[tokio::test]
async fn done_and_failed_rows_are_inserted_once_and_read_back() {
    each_backend(async |repo, p| {
        let key = format!("{p}-k");
        simple(&repo, &key, "hello").await;
        assert!(repo.get_auto_title(&key).await.unwrap().is_none());
        assert!(
            repo.insert_auto_title_done(&key, "  Tidy\n  title  ", Some("conn"), Some("model"))
                .await
                .unwrap()
        );
        let row = repo.get_auto_title(&key).await.unwrap().unwrap();
        assert_eq!(row.state, AutoTitleStatus::Done);
        assert_eq!(row.title.as_deref(), Some("Tidy title"), "空白は畳む");
        assert_eq!(row.connection.as_deref(), Some("conn"));
        assert_eq!(row.model.as_deref(), Some("model"));
        assert_eq!(row.error, None);
        // 行がすでにあれば上書きしない。
        assert!(
            !repo
                .insert_auto_title_done(&key, "Other", None, None)
                .await
                .unwrap()
        );
        assert!(
            !repo
                .insert_auto_title_failed(&key, "timeout", None, None)
                .await
                .unwrap()
        );
        let row = repo.get_auto_title(&key).await.unwrap().unwrap();
        assert_eq!(row.title.as_deref(), Some("Tidy title"));

        let failed = format!("{p}-f");
        simple(&repo, &failed, "hello").await;
        assert!(
            repo.insert_auto_title_failed(&failed, "too_long", Some("c"), None)
                .await
                .unwrap()
        );
        let row = repo.get_auto_title(&failed).await.unwrap().unwrap();
        assert_eq!(row.state, AutoTitleStatus::Failed);
        assert_eq!(row.title, None);
        assert_eq!(row.error.as_deref(), Some("too_long"));
    })
    .await;
}

#[tokio::test]
async fn invalid_titles_and_error_codes_are_refused() {
    each_backend(async |repo, p| {
        let key = format!("{p}-k");
        simple(&repo, &key, "hello").await;
        for title in ["", "  \n\u{3000} "] {
            assert!(
                repo.insert_auto_title_done(&key, title, None, None)
                    .await
                    .is_err()
            );
        }
        for code in [
            "",
            "HTTP 500: body",
            "with space",
            "日本語",
            &"a".repeat(41),
        ] {
            assert!(
                repo.insert_auto_title_failed(&key, code, None, None)
                    .await
                    .is_err(),
                "{code:?}"
            );
        }
        assert!(repo.get_auto_title(&key).await.unwrap().is_none());
        let long = "あ".repeat(500);
        assert!(
            repo.insert_auto_title_done(&key, &long, None, None)
                .await
                .unwrap()
        );
        let title = repo
            .get_auto_title(&key)
            .await
            .unwrap()
            .unwrap()
            .title
            .unwrap();
        assert_eq!(title.chars().count(), 160);
    })
    .await;
}

#[tokio::test]
async fn no_row_appears_without_a_live_conversation_and_deletion_removes_it() {
    each_backend(async |repo, p| {
        // 会話が無い。
        let ghost = format!("{p}-ghost");
        assert!(
            !repo
                .insert_auto_title_done(&ghost, "T", None, None)
                .await
                .unwrap()
        );
        assert!(repo.get_auto_title(&ghost).await.unwrap().is_none());

        // 削除後に行が復活しない。
        let key = format!("{p}-del");
        simple(&repo, &key, "hello").await;
        assert!(
            repo.insert_auto_title_done(&key, "T", None, None)
                .await
                .unwrap()
        );
        repo.delete_session(&key).await.unwrap();
        assert!(
            repo.get_auto_title(&key).await.unwrap().is_none(),
            "会話の削除で消える"
        );
        assert!(
            !repo
                .insert_auto_title_done(&key, "T2", None, None)
                .await
                .unwrap()
        );
        assert!(
            !repo
                .insert_auto_title_failed(&key, "timeout", None, None)
                .await
                .unwrap()
        );
        assert!(
            repo.get_auto_title(&key).await.unwrap().is_none(),
            "復活しない"
        );

        // 論理削除済みの会話にも入らない。
        let soft = format!("{p}-soft");
        simple(&repo, &soft, "hello").await;
        assert_eq!(
            repo.soft_delete_session(&soft, None, None, Some("admin"))
                .await
                .unwrap(),
            1
        );
        assert!(
            !repo
                .insert_auto_title_done(&soft, "T", None, None)
                .await
                .unwrap()
        );
        assert!(repo.get_auto_title(&soft).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn title_priority_is_manual_then_auto_then_native_then_prompt() {
    each_backend(async |repo, p| {
        let key = format!("{p}-k");
        put(
            &repo,
            Row {
                key: &key,
                at: 1,
                owner: Some("admin"),
                prompt: &format!("first line {p}\nsecond"),
                metadata: json!({"session_title": format!("native {p}")}),
                response: Some("answer"),
                ..Default::default()
            },
        )
        .await;
        let title_of = |s: &SessionSummary| s.title.clone().unwrap();
        let from_list = async |repo: &SessionRepository| {
            let items = listed(repo, &key).await;
            assert_eq!(items.len(), 1);
            items.into_iter().next().unwrap()
        };

        // 自動なし: ネイティブ。
        for s in [summary(&repo, &key).await, from_list(&repo).await] {
            assert_eq!(title_of(&s), format!("native {p}"));
            assert_eq!(s.auto_title, None);
        }
        // failed の行は表示に出ない。
        let failed = format!("{p}-failed");
        simple(&repo, &failed, &format!("plain prompt {p}")).await;
        repo.insert_auto_title_failed(&failed, "timeout", None, None)
            .await
            .unwrap();
        let s = summary(&repo, &failed).await;
        assert_eq!(
            (s.title.as_deref(), s.auto_title),
            (Some(format!("plain prompt {p}").as_str()), None)
        );

        // 自動あり: 自動 > ネイティブ。custom_title は手動だけのまま。
        repo.insert_auto_title_done(&key, "Auto Title", None, None)
            .await
            .unwrap();
        for s in [summary(&repo, &key).await, from_list(&repo).await] {
            assert_eq!(title_of(&s), "Auto Title");
            assert_eq!(s.auto_title.as_deref(), Some("Auto Title"));
            assert_eq!(s.custom_title, None);
        }
        // 手動 > 自動。
        repo.set_session_title(&key, Some("Manual")).await.unwrap();
        for s in [summary(&repo, &key).await, from_list(&repo).await] {
            assert_eq!(title_of(&s), "Manual");
            assert_eq!(s.custom_title.as_deref(), Some("Manual"));
            assert_eq!(s.auto_title.as_deref(), Some("Auto Title"));
        }
        // 手動を消すと自動が戻る。
        repo.set_session_title(&key, None).await.unwrap();
        for s in [summary(&repo, &key).await, from_list(&repo).await] {
            assert_eq!(title_of(&s), "Auto Title");
            assert_eq!(s.custom_title, None);
        }
        // 自動なし・ネイティブなしなら先頭の文 (自動があれば自動が先頭の文より優先)。
        let plain = format!("{p}-plain");
        simple(&repo, &plain, &format!("\n  first prompt line {p}\nmore")).await;
        assert_eq!(
            summary(&repo, &plain).await.title.unwrap(),
            format!("first prompt line {p}")
        );
        repo.insert_auto_title_done(&plain, "Auto Plain", None, None)
            .await
            .unwrap();
        assert_eq!(summary(&repo, &plain).await.title.unwrap(), "Auto Plain");
    })
    .await;
}

#[tokio::test]
async fn client_json_never_contains_auto_title() {
    each_backend(async |repo, p| {
        let key = format!("{p}-k");
        simple(&repo, &key, &format!("prompt {p}")).await;
        repo.insert_auto_title_done(&key, "Auto Title", None, None)
            .await
            .unwrap();
        let from_list = listed(&repo, &p).await.remove(0);
        for s in [summary(&repo, &key).await, from_list] {
            assert_eq!(s.auto_title.as_deref(), Some("Auto Title"));
            let json = serde_json::to_value(&s).unwrap();
            assert!(json.get("auto_title").is_none(), "{json}");
            assert_eq!(json["title"], "Auto Title");
            // 受け取る側 (`default`) では欠けていてもよい。
            let back: SessionSummary = serde_json::from_value(json).unwrap();
            assert_eq!(back.auto_title, None);
        }
    })
    .await;
}

#[tokio::test]
async fn search_finds_done_auto_titles_only() {
    each_backend(async |repo, p| {
        let hit = format!("{p}-hit");
        simple(&repo, &hit, "nothing relevant").await;
        repo.insert_auto_title_done(&hit, &format!("Zebra Migration {p}"), None, None)
            .await
            .unwrap();
        // 手動タイトルがあっても、自動タイトルで当たる。
        repo.set_session_title(&hit, Some("manual name"))
            .await
            .unwrap();

        let miss = format!("{p}-miss");
        simple(&repo, &miss, "nothing relevant").await;
        repo.insert_auto_title_failed(&miss, "timeout", None, None)
            .await
            .unwrap();

        let keys = |items: Vec<SessionSummary>| -> Vec<String> {
            items.into_iter().map(|s| s.conversation_key).collect()
        };
        // 自動タイトルにだけある語 (大文字小文字は問わない)。
        assert_eq!(
            keys(listed(&repo, &format!("zebra migration {p}")).await),
            std::slice::from_ref(&hit)
        );
        assert_eq!(
            keys(listed(&repo, "ZEBRA MIGRATION").await)
                .iter()
                .filter(|k| **k == hit)
                .count(),
            1
        );
        // 部分一致 + 他の条件 (prefix を含む語) でも落ちない。
        assert_eq!(
            keys(listed(&repo, &format!("Migration {p}")).await),
            std::slice::from_ref(&hit)
        );
        // 失敗の行・手動のみ・無関係の語は当たらない。
        assert!(listed(&repo, "no-such-term-xyz").await.is_empty());
        assert_eq!(
            keys(listed(&repo, &format!("{p}-miss")).await),
            std::slice::from_ref(&miss),
            "キー検索は従来どおり"
        );
        // ページの総数も一致する。
        let page = repo
            .list_session_page(&SessionListQuery {
                limit: 10,
                offset: 0,
                q: Some(&format!("Zebra Migration {p}")),
                include_subagents: true,
                owner: None,
                filter: SessionListFilter::default(),
            })
            .await
            .unwrap();
        assert_eq!((page.total, page.items.len()), (1, 1));
    })
    .await;
}

#[tokio::test]
async fn first_eligible_turn_picks_the_earliest_qualifying_row() {
    each_backend(async |repo, p| {
        let key = format!("{p}-k");
        let other = format!("{p}-other");
        let base = |at: i64| Row {
            key: &key,
            at,
            owner: Some("admin"),
            prompt: "q",
            response: Some("answer"),
            ..Default::default()
        };
        assert!(
            repo.first_eligible_turn(&key, "admin")
                .await
                .unwrap()
                .is_none()
        );
        // どれも対象外の行。
        put(
            &repo,
            Row {
                response: None,
                ..base(0)
            },
        )
        .await; // 完了していない
        put(
            &repo,
            Row {
                metadata: json!({"agent_origin": "subagent"}),
                ..base(1)
            },
        )
        .await; // 委譲の子
        put(
            &repo,
            Row {
                metadata: json!({"is_subagent": true}),
                ..base(1)
            },
        )
        .await; // 委譲の子 (旧)
        put(
            &repo,
            Row {
                metadata: json!({"turn_origin": "wake"}),
                ..base(2)
            },
        )
        .await; // wake
        put(
            &repo,
            Row {
                fail: true,
                response: None,
                ..base(3)
            },
        )
        .await; // 失敗
        for blank in ["", "  \n", "\u{3000}\t", "\u{00a0}\u{0085}"] {
            put(
                &repo,
                Row {
                    response: Some(blank),
                    ..base(4)
                },
            )
            .await; // 応答が空
        }
        put(
            &repo,
            Row {
                owner: Some("client-key"),
                ..base(5)
            },
        )
        .await; // admin でない
        put(
            &repo,
            Row {
                owner: None,
                ..base(5)
            },
        )
        .await; // 匿名
        put(
            &repo,
            Row {
                runtime: Some("rt-gone"),
                ..base(6)
            },
        )
        .await; // 論理削除される行
        assert_eq!(
            repo.soft_delete_session(&key, Some("rt-gone"), None, Some("admin"))
                .await
                .unwrap(),
            1
        );
        assert!(
            repo.first_eligible_turn(&key, "admin")
                .await
                .unwrap()
                .is_none(),
            "対象外の行だけなら None"
        );
        // 別の会話の行は影響しない。
        put(
            &repo,
            Row {
                key: &other,
                ..base(0)
            },
        )
        .await;
        assert!(
            repo.first_eligible_turn(&key, "admin")
                .await
                .unwrap()
                .is_none()
        );

        // received_at が遅い行を先に入れても、早い行が選ばれる (id の順ではない)。
        let late = put(
            &repo,
            Row {
                prompt: "late",
                ..base(9)
            },
        )
        .await;
        assert_eq!(
            repo.first_eligible_turn(&key, "admin")
                .await
                .unwrap()
                .unwrap()
                .id,
            late
        );
        let early = put(
            &repo,
            Row {
                prompt: "early",
                ..base(8)
            },
        )
        .await;
        let picked = repo
            .first_eligible_turn(&key, "admin")
            .await
            .unwrap()
            .unwrap();
        assert_eq!((picked.id, picked.prompt.as_str()), (early, "early"));
        assert_eq!(picked.response.as_deref(), Some("answer"));
        // 同じ時刻なら id の小さい方。後から入れた行 (id が大きい) は負ける。
        let first = put(
            &repo,
            Row {
                prompt: "tie-1",
                ..base(7)
            },
        )
        .await;
        let second = put(
            &repo,
            Row {
                prompt: "tie-2",
                ..base(7)
            },
        )
        .await;
        assert!(first < second);
        assert_eq!(
            repo.first_eligible_turn(&key, "admin")
                .await
                .unwrap()
                .unwrap()
                .id,
            first
        );
        // owner は引数で決まる。
        assert!(
            repo.first_eligible_turn(&key, "nobody")
                .await
                .unwrap()
                .is_none()
        );
        let by_client = repo
            .first_eligible_turn(&key, "client-key")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(by_client.api_key_name.as_deref(), Some("client-key"));
        // 会話の削除後は None。
        repo.delete_session(&key).await.unwrap();
        assert!(
            repo.first_eligible_turn(&key, "admin")
                .await
                .unwrap()
                .is_none()
        );
    })
    .await;
}

#[tokio::test]
async fn first_failed_turn_before_picks_the_oldest_earlier_failure() {
    each_backend(async |repo, p| {
        let key = format!("{p}-k");
        let other = format!("{p}-other");
        let base = |at: i64| Row {
            key: &key,
            at,
            owner: Some("admin"),
            prompt: "q",
            fail: true,
            ..Default::default()
        };
        let done = put(
            &repo,
            Row {
                fail: false,
                response: Some("answer"),
                ..base(10)
            },
        )
        .await;
        let done = repo
            .first_eligible_turn(&key, "admin")
            .await
            .unwrap()
            .filter(|row| row.id == done)
            .unwrap();
        // 対象外の行。
        for metadata in [
            json!({"agent_origin": "subagent"}),
            json!({"is_subagent": true}),
            json!({"turn_origin": "wake"}),
        ] {
            put(
                &repo,
                Row {
                    metadata,
                    ..base(0)
                },
            )
            .await;
        }
        put(
            &repo,
            Row {
                owner: Some("client-key"),
                ..base(0)
            },
        )
        .await;
        put(
            &repo,
            Row {
                key: &other,
                ..base(0)
            },
        )
        .await;
        put(
            &repo,
            Row {
                fail: false,
                ..base(0)
            },
        )
        .await; // 実行中
        put(
            &repo,
            Row {
                runtime: Some("rt-gone"),
                ..base(1)
            },
        )
        .await;
        repo.soft_delete_session(&key, Some("rt-gone"), None, Some("admin"))
            .await
            .unwrap();
        put(&repo, base(11)).await; // 完了した turn より後
        assert!(
            repo.first_failed_turn_before(&key, "admin", &done)
                .await
                .unwrap()
                .is_none()
        );
        put(
            &repo,
            Row {
                prompt: "newer",
                ..base(5)
            },
        )
        .await;
        put(
            &repo,
            Row {
                prompt: "older",
                ..base(4)
            },
        )
        .await;
        let found = repo
            .first_failed_turn_before(&key, "admin", &done)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.prompt, "older");
    })
    .await;
}

#[test]
fn the_recorded_policy_is_not_serialized_or_carried_into_a_handoff() {
    let row = InteractionRecord {
        metadata: json!({"ran_on_policy": "no_training", "origin_hint": "x"}),
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_value(&row).unwrap()["metadata"],
        json!({"origin_hint": "x"})
    );
    assert_eq!(KeptTurn::from(&row).metadata, json!({"origin_hint": "x"}));
}

/// 生成中に会話が削除されても、行が復活しない (PostgreSQL の `FOR SHARE` の競合)。
#[tokio::test]
async fn postgres_insert_waits_for_a_concurrent_delete_and_does_not_resurrect_the_row() {
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return;
    };
    let pool = pg_pool(&url).await;
    let repo = SessionRepository::new(pool.clone());
    let p = format!("a{}", uuid::Uuid::new_v4().simple());
    let key = format!("{p}-race");
    simple(&repo, &key, "hello").await;

    // 削除を始めて (まだコミットしない)、その間に挿入を走らせる。
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM kotoyose.interactions WHERE conversation_key=$1")
        .bind(&key)
        .execute(&mut *tx)
        .await
        .unwrap();
    let inserting = tokio::spawn({
        let repo = repo.clone();
        let key = key.clone();
        async move { repo.insert_auto_title_done(&key, "Late", None, None).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert!(!inserting.is_finished(), "削除のコミットまで待つ");
    sqlx::query("DELETE FROM kotoyose.session_auto_titles WHERE conversation_key=$1")
        .bind(&key)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(!inserting.await.unwrap().unwrap(), "削除が先なら入らない");
    assert!(repo.get_auto_title(&key).await.unwrap().is_none());

    // 論理削除でも同じ。
    let soft = format!("{p}-soft-race");
    simple(&repo, &soft, "hello").await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE kotoyose.interactions SET deleted_at=now() WHERE conversation_key=$1")
        .bind(&soft)
        .execute(&mut *tx)
        .await
        .unwrap();
    let inserting = tokio::spawn({
        let repo = repo.clone();
        let soft = soft.clone();
        async move { repo.insert_auto_title_done(&soft, "Late", None, None).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert!(!inserting.is_finished());
    tx.commit().await.unwrap();
    assert!(!inserting.await.unwrap().unwrap());
    assert!(repo.get_auto_title(&soft).await.unwrap().is_none());

    // 挿入が先に確定していれば、続く削除が行を消す。
    let kept = format!("{p}-kept");
    simple(&repo, &kept, "hello").await;
    assert!(
        repo.insert_auto_title_done(&kept, "T", None, None)
            .await
            .unwrap()
    );
    repo.delete_session(&kept).await.unwrap();
    assert!(repo.get_auto_title(&kept).await.unwrap().is_none());
    cleanup(&pool, &p).await;
}

#[tokio::test]
async fn postgres_table_refuses_a_done_row_without_a_title() {
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return;
    };
    let pool = pg_pool(&url).await;
    let key = format!("a{}-check", uuid::Uuid::new_v4().simple());
    for sql in [
        "INSERT INTO kotoyose.session_auto_titles(conversation_key,state) VALUES($1,'done')",
        "INSERT INTO kotoyose.session_auto_titles(conversation_key,title,state) VALUES($1,'t','pending')",
    ] {
        assert!(
            sqlx::query(sql).bind(&key).execute(&pool).await.is_err(),
            "{sql}"
        );
    }
}
