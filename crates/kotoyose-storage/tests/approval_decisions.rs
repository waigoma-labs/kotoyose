//! 承認の判断の記録 (`approval_decisions`) を、メモリと PostgreSQL で同じ期待値で確かめる。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行する。
//! 件数の上限は表全体に効くので、全部の試験を直列に流し、始めに表を空にする。
use chrono::{Duration, Utc};
use kotoyose_storage::*;

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn each_backend(test: impl AsyncFn(SessionRepository, Option<sqlx::PgPool>)) {
    let _serial = SERIAL.lock().await;
    test(SessionRepository::new(StoragePool::memory()), None).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        init_schema(&pool).await.unwrap();
        sqlx::query("DELETE FROM kotoyose.approval_decisions")
            .execute(&pool)
            .await
            .unwrap();
        test(SessionRepository::new(pool.clone()), Some(pool.clone())).await;
        sqlx::query("DELETE FROM kotoyose.approval_decisions")
            .execute(&pool)
            .await
            .unwrap();
    }
}

fn decision(child: &str, parent: &str, task: &str) -> ApprovalDecision {
    ApprovalDecision {
        id: 0,
        at: Utc::now(),
        conversation_key: child.into(),
        parent_conversation_key: Some(parent.into()),
        task_id: Some(task.into()),
        tool_title: "Bash: ls".into(),
        kind: "execute".into(),
        class: "execute".into(),
        stage: "judge".into(),
        decision: "allow".into(),
        judge_decision: Some("allow".into()),
        reason: "read only".into(),
        connection: Some("judge-conn".into()),
        model: Some("m".into()),
        latency_ms: Some(120),
    }
}

fn filter(conversation: Option<&str>, task: Option<&str>, limit: usize) -> DecisionFilter {
    DecisionFilter {
        conversation: conversation.map(Into::into),
        task: task.map(Into::into),
        limit,
    }
}

#[tokio::test]
async fn rows_round_trip_and_filter_by_conversation_or_task_newest_first() {
    each_backend(async |repo, _| {
        let id1 = repo
            .insert_approval_decision(&decision("c1", "p1", "t1"))
            .await
            .unwrap();
        let mut second = decision("c2", "p1", "t2");
        second.stage = "rule".into();
        second.decision = "deny".into();
        second.connection = None;
        second.model = None;
        second.latency_ms = None;
        let id2 = repo.insert_approval_decision(&second).await.unwrap();
        assert!(id2 > id1);

        let all = repo
            .list_approval_decisions(&filter(None, None, 0))
            .await
            .unwrap();
        assert_eq!(all.iter().map(|r| r.id).collect::<Vec<_>>(), [id2, id1]);
        assert_eq!(all[1].connection.as_deref(), Some("judge-conn"));
        assert_eq!(all[1].latency_ms, Some(120));
        assert_eq!(all[0].connection, None);
        // 子・親のどちらの会話キーでも、task でも絞れる。
        let by_parent = repo
            .list_approval_decisions(&filter(Some("p1"), None, 10))
            .await
            .unwrap();
        assert_eq!(by_parent.len(), 2);
        let by_child = repo
            .list_approval_decisions(&filter(Some("c1"), None, 10))
            .await
            .unwrap();
        assert_eq!(by_child.len(), 1);
        assert_eq!(by_child[0].task_id.as_deref(), Some("t1"));
        let by_task = repo
            .list_approval_decisions(&filter(None, Some("t2"), 10))
            .await
            .unwrap();
        assert_eq!(by_task.len(), 1);
        assert_eq!(by_task[0].stage, "rule");
        let none = repo
            .list_approval_decisions(&filter(Some("c1"), Some("t2"), 10))
            .await
            .unwrap();
        assert!(none.is_empty());
        let one = repo
            .list_approval_decisions(&filter(None, None, 1))
            .await
            .unwrap();
        assert_eq!(one.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn text_is_capped_at_200_chars_and_nul_is_replaced_and_bad_values_are_refused() {
    each_backend(async |repo, _| {
        let mut row = decision("cap", "p", "t");
        row.tool_title = format!("{}\u{0}x", "あ".repeat(250));
        row.reason = "y\u{0}z".into();
        repo.insert_approval_decision(&row).await.unwrap();
        let rows = repo
            .list_approval_decisions(&filter(Some("cap"), None, 10))
            .await
            .unwrap();
        assert_eq!(rows[0].tool_title.chars().count(), 200);
        assert!(!rows[0].tool_title.contains('\u{0}') && !rows[0].reason.contains('\u{0}'));
        assert_eq!(rows[0].reason.chars().count(), 3);

        // kind・connection・model も 200 文字に収める。
        let mut wide = decision("wide", "p", "t");
        wide.kind = "k".repeat(300);
        wide.connection = Some("c".repeat(300));
        wide.model = Some("m".repeat(300));
        repo.insert_approval_decision(&wide).await.unwrap();
        let rows = repo
            .list_approval_decisions(&filter(Some("wide"), None, 10))
            .await
            .unwrap();
        assert_eq!(rows[0].kind.len(), 200);
        assert_eq!(rows[0].connection.as_deref().map(str::len), Some(200));
        assert_eq!(rows[0].model.as_deref().map(str::len), Some(200));

        let mut bad_stage = decision("bad", "p", "t");
        bad_stage.stage = "other".into();
        assert!(repo.insert_approval_decision(&bad_stage).await.is_err());
        let mut bad_judged = decision("bad", "p", "t");
        bad_judged.judge_decision = Some("pass".into());
        assert!(repo.insert_approval_decision(&bad_judged).await.is_err());
        let mut bad_decision = decision("bad", "p", "t");
        bad_decision.decision = "maybe".into();
        assert!(repo.insert_approval_decision(&bad_decision).await.is_err());
        let mut nul_key = decision("bad\u{0}", "p", "t");
        assert!(repo.insert_approval_decision(&nul_key).await.is_err());
        nul_key.conversation_key = String::new();
        assert!(repo.insert_approval_decision(&nul_key).await.is_err());
        assert!(
            repo.list_approval_decisions(&filter(Some("bad"), None, 10))
                .await
                .unwrap()
                .is_empty()
        );
    })
    .await;
}

#[tokio::test]
async fn rows_older_than_30_days_are_dropped_on_the_next_write() {
    each_backend(async |repo, pool| {
        let mut old = decision("old", "p", "t");
        old.at = Utc::now() - Duration::days(DECISION_RETENTION_DAYS + 1);
        let mut fresh = decision("fresh", "p", "t");
        fresh.at = Utc::now() - Duration::days(DECISION_RETENTION_DAYS - 1);
        if let Some(pool) = &pool {
            // PostgreSQL では、古い行を先に直接入れておき、次の書き込みで消えることを見る。
            sqlx::query(
                "INSERT INTO kotoyose.approval_decisions(at,conversation_key,tool_title,kind,class,stage,decision,reason)
                 VALUES ($1,'old','t','execute','execute','judge','allow','r')",
            )
            .bind(old.at)
            .execute(pool)
            .await
            .unwrap();
        }
        repo.insert_approval_decision(&old).await.unwrap();
        repo.insert_approval_decision(&fresh).await.unwrap();
        // 消えるのを待たず、一覧は保持の期間内の行だけを返す。
        if let Some(pool) = &pool {
            sqlx::query(
                "INSERT INTO kotoyose.approval_decisions(at,conversation_key,tool_title,kind,class,stage,decision,reason)
                 VALUES ($1,'late','t','execute','execute','judge','allow','r')",
            )
            .bind(old.at)
            .execute(pool)
            .await
            .unwrap();
            assert!(
                repo.list_approval_decisions(&filter(Some("late"), None, 10))
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        assert!(
            repo.list_approval_decisions(&filter(Some("old"), None, 10))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            repo.list_approval_decisions(&filter(Some("fresh"), None, 10))
                .await
                .unwrap()
                .len(),
            1
        );
    })
    .await;
}

#[tokio::test]
async fn only_the_newest_10000_rows_are_kept() {
    each_backend(async |repo, pool| {
        match &pool {
            // PostgreSQL は件数が多いので、上限ちょうどまで直接入れてから、API で書く。
            Some(pool) => {
                sqlx::query(
                    "INSERT INTO kotoyose.approval_decisions(at,conversation_key,tool_title,kind,class,stage,decision,reason)
                     SELECT now(), 'bulk', 't', 'execute', 'execute', 'judge', 'allow', 'r'
                     FROM generate_series(1, $1)",
                )
                .bind(i32::try_from(DECISION_MAX_ROWS).unwrap())
                .execute(pool)
                .await
                .unwrap();
            }
            None => {
                for _ in 0..DECISION_MAX_ROWS {
                    repo.insert_approval_decision(&decision("bulk", "p", "t"))
                        .await
                        .unwrap();
                }
            }
        }
        let newest = repo
            .insert_approval_decision(&decision("newest", "p", "t"))
            .await
            .unwrap();
        let rows = repo
            .list_approval_decisions(&filter(None, None, DECISION_LIST_MAX))
            .await
            .unwrap();
        assert_eq!(rows[0].id, newest);
        assert_eq!(rows.len(), DECISION_LIST_MAX, "一覧の上限");
        let bulk = repo
            .list_approval_decisions(&filter(Some("bulk"), None, DECISION_LIST_MAX))
            .await
            .unwrap();
        assert_eq!(bulk.len(), DECISION_LIST_MAX);
        // 全体の数は 10,000 のまま (一番古い 1 行が消えた)。
        if let Some(pool) = &pool {
            let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM kotoyose.approval_decisions")
                .fetch_one(pool)
                .await
                .unwrap();
            assert_eq!(total, DECISION_MAX_ROWS as i64);
        }
    })
    .await;
}

#[tokio::test]
async fn deleting_a_conversation_removes_its_decisions_as_child_or_parent() {
    each_backend(async |repo, _| {
        repo.insert_approval_decision(&decision("child-a", "parent-a", "t"))
            .await
            .unwrap();
        repo.insert_approval_decision(&decision("child-b", "parent-b", "t"))
            .await
            .unwrap();
        repo.delete_session("child-a").await.unwrap();
        assert!(
            repo.list_approval_decisions(&filter(Some("child-a"), None, 10))
                .await
                .unwrap()
                .is_empty()
        );
        repo.delete_session("parent-b").await.unwrap();
        assert!(
            repo.list_approval_decisions(&filter(Some("child-b"), None, 10))
                .await
                .unwrap()
                .is_empty()
        );
    })
    .await;
}
