//! 会話ごとの既読の位置と未読の数え方 (`session_reads` / `session_read_baselines`) を、
//! メモリと PostgreSQL で同じ期待値で確かめる。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行する。
use kotoyose_storage::*;
use serde_json::{Value, json};

async fn pg_pool(url: &str) -> sqlx::PgPool {
    static SCHEMA: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    let pool = sqlx::PgPool::connect(url).await.unwrap();
    SCHEMA
        .get_or_init(|| async { init_schema(&pool).await.unwrap() })
        .await;
    pool
}

/// 各試験は自分だけの持ち主 (owner) を使う。共有の DB でも、ほかの試験の行は混ざらない。
async fn each_backend(test: impl AsyncFn(SessionRepository, String, Option<sqlx::PgPool>)) {
    let owner = || format!("o{}", uuid::Uuid::new_v4().simple());
    test(SessionRepository::new(StoragePool::memory()), owner(), None).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = pg_pool(&url).await;
        let owner = owner();
        test(
            SessionRepository::new(pool.clone()),
            owner.clone(),
            Some(pool.clone()),
        )
        .await;
        for table in ["session_reads", "session_read_baselines"] {
            sqlx::query(&format!("DELETE FROM kotoyose.{table} WHERE owner=$1"))
                .bind(&owner)
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query("DELETE FROM kotoyose.interactions WHERE api_key_name=$1")
            .bind(&owner)
            .execute(&pool)
            .await
            .unwrap();
    }
}

#[derive(Clone, Copy)]
enum End {
    Completed,
    Failed,
    /// 利用者が止めた turn。
    Cancelled,
    /// 再起動で打ち切られた turn (`fail_stale_in_progress` が残す状態)。
    Restarted,
    Running,
}

struct Turn<'a> {
    owner: &'a str,
    key: &'a str,
    end: End,
    metadata: Value,
    source: Option<&'a str>,
}

impl<'a> Turn<'a> {
    fn new(owner: &'a str, key: &'a str) -> Self {
        Self {
            owner,
            key,
            end: End::Completed,
            metadata: json!({}),
            source: None,
        }
    }

    fn end(mut self, end: End) -> Self {
        self.end = end;
        self
    }

    fn metadata(mut self, metadata: Value) -> Self {
        self.metadata = metadata;
        self
    }

    fn source(mut self, source: &'a str) -> Self {
        self.source = Some(source);
        self
    }

    async fn add(self, sessions: &SessionRepository) -> i64 {
        let id = sessions
            .record_received(InteractionRecord {
                conversation_key: Some(self.key.into()),
                runtime_session_id: Some(format!("rt-{}", uuid::Uuid::new_v4().simple())),
                model: "m".into(),
                api_key_name: Some(self.owner.into()),
                source: self.source.map(Into::into),
                metadata: self.metadata,
                prompt: "hello".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        match self.end {
            End::Completed => {
                assert!(
                    sessions
                        .record_completed(id, "ok", None, None)
                        .await
                        .unwrap()
                )
            }
            End::Failed => assert!(sessions.record_failed(id, "boom").await.unwrap()),
            End::Cancelled => assert!(sessions.record_failed(id, CANCELLED_REASON).await.unwrap()),
            End::Restarted => assert!(sessions.record_failed(id, RESTART_REASON).await.unwrap()),
            End::Running => {}
        }
        id
    }
}

/// 基準を確定する。以後に足した turn だけが未読になる。
async fn pin(sessions: &SessionRepository, owner: &str) {
    sessions.read_baseline(owner).await.unwrap();
}

async fn unread_keys(sessions: &SessionRepository, owner: &str) -> Vec<String> {
    sessions
        .unread_conversations(owner)
        .await
        .unwrap()
        .into_iter()
        .map(|unread| unread.conversation_key)
        .collect()
}

#[tokio::test]
async fn a_conversation_counts_once_with_its_latest_turn() {
    each_backend(async |sessions, owner, _pool| {
        pin(&sessions, &owner).await;
        let (a, b, c) = (
            format!("{owner}-a"),
            format!("{owner}-b"),
            format!("{owner}-c"),
        );
        let a1 = Turn::new(&owner, &a).add(&sessions).await;
        let a2 = Turn::new(&owner, &a).end(End::Failed).add(&sessions).await;
        let b1 = Turn::new(&owner, &b).add(&sessions).await;
        // 実行中は数えない。
        Turn::new(&owner, &c).end(End::Running).add(&sessions).await;
        // 自動起動の応答は利用者が読むので数える。
        let b2 = Turn::new(&owner, &b)
            .metadata(json!({"turn_origin": "wake"}))
            .add(&sessions)
            .await;
        assert!(a1 < a2 && a2 < b1 && b1 < b2);

        let unread = sessions.unread_conversations(&owner).await.unwrap();
        // 最新の未読が新しい会話から並ぶ。
        assert_eq!(
            unread
                .iter()
                .map(|u| (
                    u.conversation_key.as_str(),
                    u.interaction_id,
                    u.status.as_str(),
                    u.unread_turns
                ))
                .collect::<Vec<_>>(),
            vec![
                (b.as_str(), b2, "completed", 2),
                (a.as_str(), a2, "failed", 2)
            ]
        );
        assert!(unread.iter().all(|u| u.finished_at.is_some()));
    })
    .await;
}

#[tokio::test]
async fn seen_only_moves_forward_and_a_newer_turn_is_unread_again() {
    each_backend(async |sessions, owner, _pool| {
        pin(&sessions, &owner).await;
        let key = format!("{owner}-a");
        let t1 = Turn::new(&owner, &key).add(&sessions).await;
        let t2 = Turn::new(&owner, &key).add(&sessions).await;
        let t3 = Turn::new(&owner, &key).add(&sessions).await;

        assert_eq!(
            sessions.mark_seen(&owner, &key, t2).await.unwrap(),
            Some(t2)
        );
        let unread = sessions.unread_conversations(&owner).await.unwrap();
        assert_eq!((unread[0].interaction_id, unread[0].unread_turns), (t3, 1));

        // 古い位置が遅れて届いても戻らない (別の端末の古い画面)。
        assert_eq!(
            sessions.mark_seen(&owner, &key, t1).await.unwrap(),
            Some(t2)
        );
        assert_eq!(
            sessions.mark_seen(&owner, &key, t3).await.unwrap(),
            Some(t3)
        );
        assert!(unread_keys(&sessions, &owner).await.is_empty());

        // 同じ位置を繰り返しても変わらない。
        assert_eq!(
            sessions.mark_seen(&owner, &key, t3).await.unwrap(),
            Some(t3)
        );
        let t4 = Turn::new(&owner, &key)
            .end(End::Failed)
            .add(&sessions)
            .await;
        let unread = sessions.unread_conversations(&owner).await.unwrap();
        assert_eq!(
            (
                unread[0].interaction_id,
                unread[0].status.as_str(),
                unread[0].unread_turns
            ),
            (t4, "failed", 1)
        );
    })
    .await;
}

#[tokio::test]
async fn seen_from_several_devices_keeps_the_largest_position() {
    each_backend(async |sessions, owner, _pool| {
        pin(&sessions, &owner).await;
        let key = format!("{owner}-a");
        let mut ids = Vec::new();
        for _ in 0..8 {
            ids.push(Turn::new(&owner, &key).add(&sessions).await);
        }
        // 端末ごとに別の位置を、順不同・同時に送る。
        let mut devices = tokio::task::JoinSet::new();
        for (index, id) in ids.iter().copied().enumerate().rev() {
            let (sessions, owner, key) = (sessions.clone(), owner.clone(), key.clone());
            devices.spawn(async move {
                for _ in 0..=index % 3 {
                    sessions.mark_seen(&owner, &key, id).await.unwrap().unwrap();
                }
            });
        }
        while let Some(done) = devices.join_next().await {
            done.unwrap();
        }
        let last = *ids.last().unwrap();
        assert_eq!(
            sessions.mark_seen(&owner, &key, ids[0]).await.unwrap(),
            Some(last)
        );
        assert!(unread_keys(&sessions, &owner).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_running_turn_stays_unread_after_it_finishes() {
    each_backend(async |sessions, owner, _pool| {
        pin(&sessions, &owner).await;
        let key = format!("{owner}-a");
        let t1 = Turn::new(&owner, &key).add(&sessions).await;
        let t2 = Turn::new(&owner, &key)
            .end(End::Running)
            .add(&sessions)
            .await;
        // 実行中の turn の id を渡されても、位置は完了済みの t1 までに丸める。
        assert_eq!(
            sessions.mark_seen(&owner, &key, t2).await.unwrap(),
            Some(t1)
        );
        assert!(unread_keys(&sessions, &owner).await.is_empty());
        assert!(
            sessions
                .record_completed(t2, "ok", None, None)
                .await
                .unwrap()
        );
        assert_eq!(unread_keys(&sessions, &owner).await, vec![key.clone()]);

        // 完了した turn がまだ無い会話では、位置は動かない。
        let fresh = format!("{owner}-b");
        let only = Turn::new(&owner, &fresh)
            .end(End::Running)
            .add(&sessions)
            .await;
        assert_eq!(
            sessions.mark_seen(&owner, &fresh, only).await.unwrap(),
            Some(0)
        );
        // 範囲外の大きな値でも、将来の turn を既読にはしない。
        assert_eq!(
            sessions.mark_seen(&owner, &key, i64::MAX).await.unwrap(),
            Some(t2)
        );
        let t3 = Turn::new(&owner, &key).add(&sessions).await;
        assert_eq!(unread_keys(&sessions, &owner).await, vec![key]);
        assert!(t3 > t2);
    })
    .await;
}

#[tokio::test]
async fn owners_are_separate() {
    each_backend(async |sessions, owner, _pool| {
        let other = format!("{owner}-other");
        pin(&sessions, &owner).await;
        pin(&sessions, &other).await;
        let key = format!("{owner}-a");
        let id = Turn::new(&owner, &key).add(&sessions).await;
        Turn::new(&other, &format!("{other}-a"))
            .add(&sessions)
            .await;

        assert_eq!(unread_keys(&sessions, &owner).await, vec![key.clone()]);
        assert_eq!(
            unread_keys(&sessions, &other).await,
            vec![format!("{other}-a")]
        );
        // 別の持ち主の会話には既読を付けられず、自分の位置も動かない。
        assert_eq!(sessions.mark_seen(&other, &key, id).await.unwrap(), None);
        assert_eq!(unread_keys(&sessions, &owner).await, vec![key.clone()]);
        // 同じ会話キーでも、持ち主ごとに位置を持つ。
        let shared = Turn::new(&other, &key).add(&sessions).await;
        assert_eq!(
            sessions.mark_seen(&other, &key, shared).await.unwrap(),
            Some(shared)
        );
        assert_eq!(unread_keys(&sessions, &owner).await, vec![key]);
        assert!(
            unread_keys(&sessions, &other)
                .await
                .contains(&format!("{other}-a"))
        );
    })
    .await;
}

#[tokio::test]
async fn deleted_conversations_are_not_counted_and_cannot_be_marked() {
    each_backend(async |sessions, owner, _pool| {
        pin(&sessions, &owner).await;
        let (gone, soft, kept) = (
            format!("{owner}-gone"),
            format!("{owner}-soft"),
            format!("{owner}-kept"),
        );
        let gone_id = Turn::new(&owner, &gone).add(&sessions).await;
        Turn::new(&owner, &soft).add(&sessions).await;
        Turn::new(&owner, &kept).add(&sessions).await;
        sessions.mark_seen(&owner, &gone, gone_id).await.unwrap();
        let second = Turn::new(&owner, &gone).add(&sessions).await;

        // 物理削除: 未読からも、既読の位置からも消える。
        sessions.delete_session(&gone).await.unwrap();
        assert_eq!(
            sessions.mark_seen(&owner, &gone, second).await.unwrap(),
            None
        );
        // 論理削除 (deleted_at): 数えない。
        let removed = sessions
            .delete_session_selection(
                &soft,
                SessionSelection {
                    runtime: None,
                    provider: None,
                    scope: SessionScope::All,
                    subagents: SessionSubagents::Include,
                },
            )
            .await
            .unwrap();
        assert_eq!(removed, 1);
        assert_eq!(unread_keys(&sessions, &owner).await, vec![kept]);
        assert_eq!(
            sessions.mark_seen(&owner, &soft, i64::MAX).await.unwrap(),
            None
        );
    })
    .await;
}

#[tokio::test]
async fn deleting_a_conversation_drops_its_read_position() {
    each_backend(async |sessions, owner, pool| {
        pin(&sessions, &owner).await;
        let key = format!("{owner}-a");
        let id = Turn::new(&owner, &key).add(&sessions).await;
        sessions.mark_seen(&owner, &key, id).await.unwrap();
        if let Some(pool) = &pool {
            assert_eq!(read_rows(pool, &key).await, 1);
        }
        sessions.delete_session(&key).await.unwrap();
        if let Some(pool) = &pool {
            assert_eq!(read_rows(pool, &key).await, 0);
        }
    })
    .await;
}

async fn read_rows(pool: &sqlx::PgPool, key: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM kotoyose.session_reads WHERE conversation_key=$1")
        .bind(key)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn delegated_children_and_imports_are_not_counted() {
    each_backend(async |sessions, owner, _pool| {
        pin(&sessions, &owner).await;
        let child = format!("{owner}-child");
        let flagged = format!("{owner}-flagged");
        let imported = format!("{owner}-import");
        let normal = format!("{owner}-normal");
        // 委譲の子: metadata の `agent_origin = "subagent"` (委譲が付ける印)。
        Turn::new(&owner, &child)
            .metadata(json!({"agent_origin": "subagent", "parent_conversation_key": "p"}))
            .add(&sessions)
            .await;
        // 同じ意味の `is_subagent = true`。
        Turn::new(&owner, &flagged)
            .metadata(json!({"is_subagent": true}))
            .add(&sessions)
            .await;
        Turn::new(&owner, &imported)
            .source("import")
            .add(&sessions)
            .await;
        Turn::new(&owner, &normal).add(&sessions).await;
        assert_eq!(unread_keys(&sessions, &owner).await, vec![normal]);
    })
    .await;
}

#[tokio::test]
async fn turns_before_the_baseline_are_read() {
    each_backend(async |sessions, owner, _pool| {
        let old = format!("{owner}-old");
        let old_id = Turn::new(&owner, &old).add(&sessions).await;
        // 最初に数えた時点が基準になり、それ以前の turn は既読として扱う。
        assert!(unread_keys(&sessions, &owner).await.is_empty());
        let baseline = sessions.read_baseline(&owner).await.unwrap();
        assert!(baseline >= old_id);
        let fresh = format!("{owner}-fresh");
        let fresh_id = Turn::new(&owner, &fresh).add(&sessions).await;
        assert!(fresh_id > baseline);
        // 基準より前の会話に新しい turn が付けば、その turn だけが未読になる。
        let again = Turn::new(&owner, &old).add(&sessions).await;
        let unread = sessions.unread_conversations(&owner).await.unwrap();
        assert_eq!(
            unread
                .iter()
                .map(|u| (u.conversation_key.clone(), u.unread_turns))
                .collect::<Vec<_>>(),
            vec![(old.clone(), 1), (fresh, 1)]
        );
        assert_eq!(unread[0].interaction_id, again);
        // 基準は動かない。
        assert_eq!(sessions.read_baseline(&owner).await.unwrap(), baseline);
    })
    .await;
}

#[tokio::test]
async fn marking_seen_pins_the_baseline_too() {
    each_backend(async |sessions, owner, _pool| {
        let old = format!("{owner}-old");
        Turn::new(&owner, &old).add(&sessions).await;
        // 未読を数える前に既読を付けても、それ以前の turn は未読にならない。
        let other = format!("{owner}-other");
        let other_id = Turn::new(&owner, &other).add(&sessions).await;
        sessions.mark_seen(&owner, &other, other_id).await.unwrap();
        assert!(unread_keys(&sessions, &owner).await.is_empty());
    })
    .await;
}

/// 移行の時点の基準は `admin` の分だけが SQL で作られる (PostgreSQL のみ)。
#[tokio::test]
async fn migration_seeds_the_admin_baseline() {
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return;
    };
    let pool = pg_pool(&url).await;
    let seeded: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM kotoyose.session_read_baselines WHERE owner='admin'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(seeded, 1);
    // 移行の再実行で基準が動かないことは、専用の DB を使う移行の試験で確かめる
    // (共有の DB で `init_schema` を重ねると、ほかの試験と deadlock する)。
}

#[tokio::test]
async fn a_stopped_turn_is_not_unread_but_failures_and_restarts_are() {
    each_backend(async |sessions, owner, pool| {
        pin(&sessions, &owner).await;
        let (stopped, failed, restarted, mixed) = (
            format!("{owner}-stopped"),
            format!("{owner}-failed"),
            format!("{owner}-restarted"),
            format!("{owner}-mixed"),
        );
        Turn::new(&owner, &stopped)
            .end(End::Cancelled)
            .add(&sessions)
            .await;
        Turn::new(&owner, &failed)
            .end(End::Failed)
            .add(&sessions)
            .await;
        Turn::new(&owner, &restarted)
            .end(End::Restarted)
            .add(&sessions)
            .await;
        // 止めた turn の前に未読の turn がある会話は、その turn のぶんだけ未読に残る。
        let before = Turn::new(&owner, &mixed).add(&sessions).await;
        Turn::new(&owner, &mixed)
            .end(End::Cancelled)
            .add(&sessions)
            .await;

        let unread = sessions.unread_conversations(&owner).await.unwrap();
        assert_eq!(
            unread
                .iter()
                .map(|u| (u.conversation_key.clone(), u.interaction_id, u.unread_turns))
                .collect::<Vec<_>>(),
            vec![
                (mixed, before, 1),
                (restarted.clone(), unread[1].interaction_id, 1),
                (failed, unread[2].interaction_id, 1),
            ]
        );
        assert_eq!(unread[1].status, "failed");
        // 実際の再起動の処理 (`fail_stale_in_progress`) が残す状態も未読になる。
        // この処理は DB 全体の実行中の行に効くので、共有しないメモリ版だけで流す。
        if pool.is_none() {
            let stale = format!("{owner}-stale");
            Turn::new(&owner, &stale)
                .end(End::Running)
                .add(&sessions)
                .await;
            sessions
                .fail_stale_in_progress(
                    chrono::Utc::now() + chrono::Duration::minutes(1),
                    RESTART_REASON,
                )
                .await
                .unwrap();
            assert!(unread_keys(&sessions, &owner).await.contains(&stale));
        }
    })
    .await;
}

#[tokio::test]
async fn a_failed_turn_that_is_resumed_is_not_reported() {
    each_backend(async |sessions, owner, _pool| {
        pin(&sessions, &owner).await;
        let mut ids = Vec::new();
        for state in ["pending", "done", "skipped"] {
            let key = format!("{owner}-{state}");
            Turn::new(&owner, &key)
                .end(End::Restarted)
                .add(&sessions)
                .await;
            let row = sessions
                .latest_parent_turn(&owner, &key)
                .await
                .unwrap()
                .unwrap();
            sessions
                .merge_interaction_metadata(row.id, &json!({"auto_resume": state}))
                .await
                .unwrap();
            ids.push(key);
        }
        let unread = unread_keys(&sessions, &owner).await;
        assert!(!unread.contains(&ids[0]) && !unread.contains(&ids[1]));
        assert!(
            unread.contains(&ids[2]),
            "one that is not resumed is reported"
        );
    })
    .await;
}

#[tokio::test]
async fn only_the_most_recent_turns_are_counted() {
    each_backend(async |sessions, owner, _pool| {
        pin(&sessions, &owner).await;
        let keys: Vec<String> = (0..5).map(|n| format!("{owner}-{n}")).collect();
        for key in &keys {
            Turn::new(&owner, key).add(&sessions).await;
        }
        // 止めた turn は範囲の件数に入らない (数える条件を満たす turn だけで数える)。
        Turn::new(&owner, &keys[0])
            .end(End::Cancelled)
            .add(&sessions)
            .await;
        let recent = |n| {
            let sessions = sessions.clone();
            let owner = owner.clone();
            async move {
                sessions
                    .unread_conversations_within(&owner, n)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|u| u.conversation_key)
                    .collect::<Vec<_>>()
            }
        };
        assert_eq!(
            recent(3).await,
            [keys[4].clone(), keys[3].clone(), keys[2].clone()]
        );
        assert_eq!(recent(5).await.len(), 5);
        assert!(recent(0).await.is_empty());
        // 既読になった turn も範囲の件数に入るので、古い未読は範囲の外に出る。
        let newest = sessions.unread_conversations(&owner).await.unwrap()[0].interaction_id;
        sessions.mark_seen(&owner, &keys[4], newest).await.unwrap();
        assert_eq!(recent(2).await, [keys[3].clone()]);
    })
    .await;
}

/// 索引と基準が無い旧い DB に `init_schema` を流しても、移行の時点の基準が `admin` に入り、索引ができる (PostgreSQL のみ)。
#[tokio::test]
async fn migrating_an_old_database_pins_the_admin_baseline_and_builds_the_index() {
    use sqlx::{ConnectOptions, postgres::PgConnectOptions};
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return;
    };
    let admin = pg_pool(&url).await;
    let name = format!("migrate_{}", uuid::Uuid::new_v4().simple());
    if let Err(error) = sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
    {
        eprintln!("skipped: cannot create a scratch database: {error}");
        return;
    }
    let options: PgConnectOptions = url.parse::<PgConnectOptions>().unwrap().database(&name);
    let pool = sqlx::PgPool::connect_with(options.disable_statement_logging())
        .await
        .unwrap();
    init_schema(&pool).await.unwrap();
    let sessions = SessionRepository::new(pool.clone());
    // 旧い DB の履歴 (導入前の turn) を入れ、新しい objects を取り除いて旧スキーマに戻す。
    let old = format!("{name}-old");
    let old_id = Turn::new("admin", &old).add(&sessions).await;
    for statement in [
        "DROP INDEX kotoyose.idx_interactions_unread",
        "DROP TABLE kotoyose.session_reads",
        "DROP TABLE kotoyose.session_read_baselines",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }

    init_schema(&pool).await.unwrap();
    let index: Option<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes
         WHERE schemaname='kotoyose' AND indexname='idx_interactions_unread'",
    )
    .fetch_optional(&pool)
    .await
    .unwrap();
    let definition = index.expect("the unread index is built by the migration");
    assert!(
        definition.contains("api_key_name IS NOT NULL"),
        "{definition}"
    );
    assert!(!definition.contains("INCLUDE"), "{definition}");
    let baseline: i64 = sqlx::query_scalar(
        "SELECT interaction_id FROM kotoyose.session_read_baselines WHERE owner='admin'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(baseline, old_id);
    // 導入前の turn は既読、導入後の turn は未読。
    assert!(unread_keys(&sessions, "admin").await.is_empty());
    let fresh = format!("{name}-fresh");
    Turn::new("admin", &fresh).add(&sessions).await;
    assert_eq!(unread_keys(&sessions, "admin").await, vec![fresh]);
    // 移行を繰り返しても基準は動かない。
    init_schema(&pool).await.unwrap();
    assert_eq!(sessions.read_baseline("admin").await.unwrap(), baseline);

    pool.close().await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
}
