//! 追加メッセージのキュー (`session_queued_messages` / `session_queue_state`) を、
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

/// `hold_all_queues` は共有 DB の全会話に効くので、それを試す 1 件だけは他と同時に走らせない。
static GLOBAL: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

async fn each_backend(test: impl AsyncFn(SessionRepository, String)) {
    let _shared = GLOBAL.read().await;
    run_backends(test).await;
}

async fn each_backend_alone(test: impl AsyncFn(SessionRepository, String)) {
    let _exclusive = GLOBAL.write().await;
    run_backends(test).await;
}

async fn run_backends(test: impl AsyncFn(SessionRepository, String)) {
    let prefix = format!("q{}", uuid::Uuid::new_v4().simple());
    test(SessionRepository::new(StoragePool::memory()), prefix).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = pg_pool(&url).await;
        let prefix = format!("q{}", uuid::Uuid::new_v4().simple());
        test(SessionRepository::new(pool.clone()), prefix.clone()).await;
        for table in ["session_queued_messages", "session_queue_state"] {
            sqlx::query(&format!(
                "DELETE FROM kotoyose.{table} WHERE conversation_key LIKE $1"
            ))
            .bind(format!("{prefix}%"))
            .execute(&pool)
            .await
            .unwrap();
        }
    }
}

const LIMITS: QueueLimits = QueueLimits {
    max_items: 3,
    max_bytes: 1_000,
    max_images: 2,
};

/// 会話が残っていることを示す行を 1 つ入れる (戻すときの会話の確認に使う)。
async fn seed(sessions: &SessionRepository, key: &str) {
    sessions
        .record_received(InteractionRecord {
            conversation_key: Some(key.into()),
            runtime_session_id: Some(format!("rt-{}", uuid::Uuid::new_v4().simple())),
            model: "m".into(),
            api_key_name: Some("admin".into()),
            prompt: "hello".into(),
            ..Default::default()
        })
        .await
        .unwrap();
}

/// まだ会話の行が無い会話にだけ、行を 1 つ入れる (積むときの会話の確認を通すため)。1 会話に 1 回だけ。
async fn conversation(sessions: &SessionRepository, key: &str) {
    static SEEDED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let first = {
        let mut seeded = SEEDED.lock().unwrap();
        let first = !seeded.iter().any(|seeded| seeded == key);
        if first {
            seeded.push(key.to_owned());
        }
        first
    };
    if first {
        seed(sessions, key).await;
    }
}

fn settings() -> Value {
    json!({"model": "boss", "approvals": true})
}

async fn add(sessions: &SessionRepository, key: &str, text: &str) -> QueuedMessage {
    conversation(sessions, key).await;
    match sessions
        .enqueue_message(key, &json!(text), &settings(), LIMITS)
        .await
        .unwrap()
    {
        EnqueueOutcome::Added(item) => item,
        other => panic!("not added: {other:?}"),
    }
}

fn texts(snapshot: &QueueSnapshot) -> Vec<String> {
    snapshot
        .items
        .iter()
        .map(|item| item.content.as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn messages_keep_their_order_and_the_limits_hold() {
    each_backend(async |sessions, prefix| {
        let key = format!("{prefix}-a");
        let first = add(&sessions, &key, "one").await;
        let second = add(&sessions, &key, "two").await;
        add(&sessions, &key, "three").await;
        assert!(first.id < second.id);
        assert_eq!(first.settings, settings());
        let settings_len = i64::try_from(settings().to_string().len()).unwrap();
        assert_eq!(
            first.size_bytes,
            5 + settings_len,
            "size is the JSON length of content and settings"
        );
        // 件数の上限。
        assert_eq!(
            sessions
                .enqueue_message(&key, &json!("four"), &settings(), LIMITS)
                .await
                .unwrap(),
            EnqueueOutcome::TooMany
        );
        let snapshot = sessions.queue_snapshot(&key).await.unwrap();
        assert_eq!(texts(&snapshot), ["one", "two", "three"]);
        assert!(snapshot.hold.is_none());
        // 別の会話は数えない。
        let other = format!("{prefix}-b");
        add(&sessions, &other, "x").await;
        // 合計サイズの上限は積む前に判定し、超えるなら何も残さない。
        let big = json!("x".repeat(996));
        assert_eq!(
            sessions
                .enqueue_message(&other, &big, &settings(), LIMITS)
                .await
                .unwrap(),
            EnqueueOutcome::TooLarge
        );
        assert_eq!(
            sessions.queue_snapshot(&other).await.unwrap().items.len(),
            1
        );
    })
    .await;
}

#[tokio::test]
async fn editing_checks_the_total_size_and_the_row() {
    each_backend(async |sessions, prefix| {
        let key = format!("{prefix}-edit");
        let first = add(&sessions, &key, "one").await;
        let second = add(&sessions, &key, &"y".repeat(800)).await;
        let UpdateOutcome::Updated(edited) = sessions
            .update_queued_message(
                &key,
                first.id,
                &json!("uno"),
                Some(&json!({"model": "m2"})),
                1_000,
            )
            .await
            .unwrap()
        else {
            panic!("updated");
        };
        assert_eq!(edited.content, json!("uno"));
        assert_eq!(edited.settings, json!({"model": "m2"}));
        assert!(edited.edited_at.is_some());
        // 設定を渡さなければ、積んだ時点の設定を保つ。
        let UpdateOutcome::Updated(kept) = sessions
            .update_queued_message(&key, first.id, &json!("eins"), None, 1_000)
            .await
            .unwrap()
        else {
            panic!("updated");
        };
        assert_eq!(kept.settings, json!({"model": "m2"}));
        // 自分自身を除いた合計で判定する。
        assert_eq!(
            sessions
                .update_queued_message(&key, first.id, &json!("z".repeat(200)), None, 1_000)
                .await
                .unwrap(),
            UpdateOutcome::TooLarge
        );
        let UpdateOutcome::Updated(grown) = sessions
            .update_queued_message(&key, second.id, &json!("y".repeat(850)), None, 1_000)
            .await
            .unwrap()
        else {
            panic!("updated");
        };
        let settings_len = i64::try_from(settings().to_string().len()).unwrap();
        assert_eq!(grown.size_bytes, 852 + settings_len);
        assert_eq!(
            sessions
                .update_queued_message(&key, 999_999, &json!("a"), None, 1_000)
                .await
                .unwrap(),
            UpdateOutcome::NotFound
        );
        assert_eq!(
            sessions.queue_snapshot(&key).await.unwrap().items[0].content,
            json!("eins")
        );
    })
    .await;
}

#[tokio::test]
async fn deleting_the_last_message_also_clears_the_hold() {
    each_backend(async |sessions, prefix| {
        let key = format!("{prefix}-del");
        // キューが空の会話は保留にしない。
        assert!(!sessions.hold_queue(&key, "failed").await.unwrap());
        let first = add(&sessions, &key, "one").await;
        let second = add(&sessions, &key, "two").await;
        assert!(sessions.hold_queue(&key, "failed").await.unwrap());
        // すでに保留なら、理由を変えない。
        assert!(!sessions.hold_queue(&key, "stopped").await.unwrap());
        let snapshot = sessions.queue_snapshot(&key).await.unwrap();
        assert_eq!(snapshot.hold.as_ref().unwrap().reason, "failed");
        // 保留中も積める。
        let third = add(&sessions, &key, "three").await;
        assert!(
            sessions
                .delete_queued_message(&key, first.id)
                .await
                .unwrap()
        );
        assert!(
            !sessions
                .delete_queued_message(&key, first.id)
                .await
                .unwrap()
        );
        assert!(sessions.queue_snapshot(&key).await.unwrap().hold.is_some());
        assert!(
            sessions
                .delete_queued_message(&key, second.id)
                .await
                .unwrap()
        );
        assert!(
            sessions
                .delete_queued_message(&key, third.id)
                .await
                .unwrap()
        );
        assert_eq!(
            sessions.queue_snapshot(&key).await.unwrap(),
            QueueSnapshot::default()
        );
        // 全件の削除は保留も消す。
        add(&sessions, &key, "again").await;
        sessions.hold_queue(&key, "timeout").await.unwrap();
        assert_eq!(sessions.clear_queued_messages(&key).await.unwrap(), 1);
        assert_eq!(
            sessions.queue_snapshot(&key).await.unwrap(),
            QueueSnapshot::default()
        );
        assert_eq!(sessions.clear_queued_messages(&key).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
async fn hold_reasons_must_be_codes() {
    each_backend(async |sessions, prefix| {
        let key = format!("{prefix}-code");
        add(&sessions, &key, "one").await;
        assert!(sessions.hold_queue(&key, "Not A Code").await.is_err());
        assert!(sessions.hold_queue(&key, "").await.is_err());
        assert!(sessions.hold_all_queues("bad reason").await.is_err());
        assert!(sessions.queue_snapshot(&key).await.unwrap().hold.is_none());
    })
    .await;
}

#[tokio::test]
async fn a_held_enqueue_holds_in_the_same_step_and_keeps_an_earlier_reason() {
    each_backend(async |sessions, prefix| {
        let key = format!("{prefix}-held");
        conversation(&sessions, &key).await;
        // 空のキューへ積んでも、積むのと同時に保留になる (積んだ直後に自動の取り出しが割り込めない)。
        let unbounded = QueueLimits {
            max_items: usize::MAX,
            max_bytes: i64::MAX,
            max_images: usize::MAX,
        };
        let EnqueueOutcome::Added(first) = sessions
            .enqueue_message_held(
                &key,
                &json!("one"),
                &settings(),
                unbounded,
                "steer_unconfirmed",
            )
            .await
            .unwrap()
        else {
            panic!("added");
        };
        let snapshot = sessions.queue_snapshot(&key).await.unwrap();
        assert_eq!(texts(&snapshot), ["one"]);
        assert_eq!(snapshot.hold.as_ref().unwrap().reason, "steer_unconfirmed");
        assert_eq!(
            sessions.take_queued_messages(&key, true).await.unwrap(),
            TakeOutcome::Held
        );
        // すでに保留なら理由は変えない。上限 (`LIMITS` は 3 件) を超えても積める。
        for text in ["two", "three", "four"] {
            sessions
                .enqueue_message_held(&key, &json!(text), &settings(), unbounded, "other")
                .await
                .unwrap();
        }
        let snapshot = sessions.queue_snapshot(&key).await.unwrap();
        assert_eq!(snapshot.items.len(), 4);
        assert_eq!(snapshot.items[0].id, first.id);
        assert_eq!(snapshot.hold.unwrap().reason, "steer_unconfirmed");
        assert!(
            sessions
                .enqueue_message_held(&key, &json!("x"), &settings(), unbounded, "Not A Code")
                .await
                .is_err()
        );
    })
    .await;
}

#[tokio::test]
async fn taking_removes_the_messages_and_respects_the_hold() {
    each_backend(async |sessions, prefix| {
        let key = format!("{prefix}-take");
        assert_eq!(
            sessions.take_queued_messages(&key, true).await.unwrap(),
            TakeOutcome::Empty
        );
        add(&sessions, &key, "one").await;
        add(&sessions, &key, "two").await;
        sessions.hold_queue(&key, "failed").await.unwrap();
        // 保留中は自動の取り出しに応じない。
        assert_eq!(
            sessions.take_queued_messages(&key, true).await.unwrap(),
            TakeOutcome::Held
        );
        assert_eq!(sessions.queue_snapshot(&key).await.unwrap().items.len(), 2);
        // 利用者の操作 (保留を無視する) は取り出し、保留の印も消える。
        let TakeOutcome::Taken(items) = sessions.take_queued_messages(&key, false).await.unwrap()
        else {
            panic!("taken");
        };
        assert_eq!(
            items
                .iter()
                .map(|item| item.content.clone())
                .collect::<Vec<_>>(),
            [json!("one"), json!("two")]
        );
        assert_eq!(
            sessions.queue_snapshot(&key).await.unwrap(),
            QueueSnapshot::default()
        );
        // 送れなかったときは、元の id と順序のまま戻る。保留は指定したときだけ付く。
        let later = add(&sessions, &key, "three").await;
        seed(&sessions, &key).await;
        assert!(
            sessions
                .restore_queued_messages(&key, &items, Some("start_failed"))
                .await
                .unwrap()
        );
        let snapshot = sessions.queue_snapshot(&key).await.unwrap();
        assert_eq!(texts(&snapshot), ["one", "two", "three"]);
        assert_eq!(
            snapshot
                .items
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>(),
            [items[0].id, items[1].id, later.id]
        );
        assert_eq!(snapshot.hold.unwrap().reason, "start_failed");
        // 同じものを 2 度戻しても増えない。
        assert!(
            sessions
                .restore_queued_messages(&key, &items, None)
                .await
                .unwrap()
        );
        assert_eq!(sessions.queue_snapshot(&key).await.unwrap().items.len(), 3);
        // 取り出した後に会話が消えていたら、孤児の行を残さず捨てる。
        let gone = format!("{prefix}-gone-after-take");
        add(&sessions, &gone, "one").await;
        let TakeOutcome::Taken(taken) = sessions.take_queued_messages(&gone, false).await.unwrap()
        else {
            panic!("taken");
        };
        sessions.delete_session(&gone).await.unwrap();
        assert!(
            !sessions
                .restore_queued_messages(&gone, &taken, Some("start_failed"))
                .await
                .unwrap()
        );
        assert_eq!(
            sessions.queue_snapshot(&gone).await.unwrap(),
            QueueSnapshot::default()
        );
    })
    .await;
}

#[tokio::test]
async fn racing_takes_hand_each_message_to_exactly_one_taker() {
    each_backend(async |sessions, prefix| {
        let key = format!("{prefix}-race");
        add(&sessions, &key, "one").await;
        add(&sessions, &key, "two").await;
        let sessions = std::sync::Arc::new(sessions);
        let takers: Vec<_> = (0..8)
            .map(|_| {
                let (sessions, key) = (sessions.clone(), key.clone());
                tokio::spawn(
                    async move { sessions.take_queued_messages(&key, true).await.unwrap() },
                )
            })
            .collect();
        let mut taken = 0;
        for taker in takers {
            if let TakeOutcome::Taken(items) = taker.await.unwrap() {
                taken += items.len();
            }
        }
        assert_eq!(taken, 2);
        assert!(
            sessions
                .queue_snapshot(&key)
                .await
                .unwrap()
                .items
                .is_empty()
        );
    })
    .await;
}

#[tokio::test]
async fn racing_enqueues_never_exceed_the_limit() {
    each_backend(async |sessions, prefix| {
        let key = format!("{prefix}-limit");
        conversation(&sessions, &key).await;
        let sessions = std::sync::Arc::new(sessions);
        let adders: Vec<_> = (0..10)
            .map(|i| {
                let (sessions, key) = (sessions.clone(), key.clone());
                tokio::spawn(async move {
                    sessions
                        .enqueue_message(&key, &json!(format!("m{i}")), &settings(), LIMITS)
                        .await
                        .unwrap()
                })
            })
            .collect();
        let mut added = 0;
        for adder in adders {
            if matches!(adder.await.unwrap(), EnqueueOutcome::Added(_)) {
                added += 1;
            }
        }
        assert_eq!(added, 3);
        assert_eq!(sessions.queue_snapshot(&key).await.unwrap().items.len(), 3);
    })
    .await;
}

#[tokio::test]
async fn holding_everything_at_startup_holds_open_queues_and_keeps_earlier_reasons() {
    each_backend_alone(async |sessions, prefix| {
        let (a, b, empty) = (
            format!("{prefix}-a"),
            format!("{prefix}-b"),
            format!("{prefix}-empty"),
        );
        add(&sessions, &a, "one").await;
        add(&sessions, &b, "two").await;
        sessions.hold_queue(&b, "failed").await.unwrap();
        sessions.hold_all_queues("host_restart").await.unwrap();
        let reason = async |key: &str| {
            sessions
                .queue_snapshot(key)
                .await
                .unwrap()
                .hold
                .map(|hold| hold.reason)
        };
        assert_eq!(reason(&a).await.as_deref(), Some("host_restart"));
        assert_eq!(reason(&b).await.as_deref(), Some("failed"));
        // 解くのは指定した理由の保留だけ。
        assert!(
            !sessions
                .release_queue_hold(&b, "host_restart")
                .await
                .unwrap()
        );
        assert_eq!(reason(&b).await.as_deref(), Some("failed"));
        assert!(
            sessions
                .release_queue_hold(&a, "host_restart")
                .await
                .unwrap()
        );
        assert_eq!(reason(&a).await, None);
        assert!(
            sessions
                .queue_snapshot(&empty)
                .await
                .unwrap()
                .hold
                .is_none()
        );
    })
    .await;
}

#[tokio::test]
async fn deleting_a_conversation_removes_its_queue_and_hold() {
    each_backend(async |sessions, prefix| {
        let key = format!("{prefix}-gone");
        let kept = format!("{prefix}-kept");
        add(&sessions, &key, "one").await;
        add(&sessions, &kept, "two").await;
        sessions.hold_queue(&key, "failed").await.unwrap();
        sessions.delete_session(&key).await.unwrap();
        assert_eq!(
            sessions.queue_snapshot(&key).await.unwrap(),
            QueueSnapshot::default()
        );
        assert_eq!(sessions.queue_snapshot(&kept).await.unwrap().items.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn nothing_is_queued_for_a_conversation_that_is_gone_and_a_delete_leaves_no_row() {
    each_backend(async |sessions, prefix| {
        let held = async |key: &str| {
            sessions
                .enqueue_message_held(key, &json!("x"), &settings(), LIMITS, "stopped")
                .await
        };
        // 会話の行が 1 つも無い (まだ無い・もう無い) 会話には、積まない。行も保留の印も残らない。
        let key = format!("{prefix}-never");
        assert_eq!(
            sessions
                .enqueue_message(&key, &json!("x"), &settings(), LIMITS)
                .await
                .unwrap(),
            EnqueueOutcome::ConversationGone
        );
        assert_eq!(held(&key).await.unwrap(), EnqueueOutcome::ConversationGone);
        assert_eq!(
            sessions.queue_snapshot(&key).await.unwrap(),
            QueueSnapshot::default()
        );
        // 積んだ後に会話を削除すると、行も保留も消え、その後の追加は断られる (会話は復活しない)。
        let key = format!("{prefix}-deleted");
        add(&sessions, &key, "one").await;
        sessions.hold_queue(&key, "failed").await.unwrap();
        sessions.delete_session(&key).await.unwrap();
        assert_eq!(
            sessions
                .enqueue_message(&key, &json!("late"), &settings(), LIMITS)
                .await
                .unwrap(),
            EnqueueOutcome::ConversationGone
        );
        assert_eq!(held(&key).await.unwrap(), EnqueueOutcome::ConversationGone);
        assert_eq!(
            sessions.queue_snapshot(&key).await.unwrap(),
            QueueSnapshot::default()
        );
        assert_eq!(sessions.queued_count(&key).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
async fn deleting_every_interaction_by_selection_also_removes_the_queue() {
    each_backend(async |sessions, prefix| {
        let key = format!("{prefix}-selection");
        add(&sessions, &key, "one").await;
        sessions.hold_queue(&key, "failed").await.unwrap();
        let everything = SessionSelection {
            runtime: None,
            provider: None,
            scope: SessionScope::All,
            subagents: SessionSubagents::Include,
        };
        sessions
            .delete_session_selection_with_handoffs(&key, everything)
            .await
            .unwrap();
        assert_eq!(
            sessions.queue_snapshot(&key).await.unwrap(),
            QueueSnapshot::default()
        );
        assert_eq!(
            sessions
                .enqueue_message(&key, &json!("late"), &settings(), LIMITS)
                .await
                .unwrap(),
            EnqueueOutcome::ConversationGone
        );
    })
    .await;
}

#[tokio::test]
async fn images_are_counted_across_the_queue_inside_the_lock() {
    each_backend(async |sessions, prefix| {
        let key = format!("{prefix}-images");
        conversation(&sessions, &key).await;
        let image = |n: u32| json!({"type": "image_url", "image_url": {"url": format!("u{n}")}});
        let with = |images: Vec<Value>| {
            let mut parts = vec![json!({"type": "text", "text": "t"})];
            parts.extend(images);
            Value::Array(parts)
        };
        let big = QueueLimits {
            max_bytes: 100_000,
            max_items: 10,
            ..LIMITS
        };
        let add = |content: Value| {
            let (sessions, key) = (&sessions, key.clone());
            async move {
                sessions
                    .enqueue_message(&key, &content, &settings(), big)
                    .await
                    .unwrap()
            }
        };
        assert!(matches!(
            add(with(vec![image(1)])).await,
            EnqueueOutcome::Added(_)
        ));
        assert!(matches!(
            add(with(vec![image(2)])).await,
            EnqueueOutcome::Added(_)
        ));
        assert_eq!(
            add(with(vec![image(3)])).await,
            EnqueueOutcome::TooManyImages
        );
        // 本文だけは積める。
        assert!(matches!(
            add(json!("plain")).await,
            EnqueueOutcome::Added(_)
        ));
        assert_eq!(sessions.queued_count(&key).await.unwrap(), 3);
        assert_eq!(
            sessions
                .queued_count(&format!("{prefix}-none"))
                .await
                .unwrap(),
            0
        );
    })
    .await;
}

#[tokio::test]
async fn editing_counts_the_settings_in_the_size() {
    each_backend(async |sessions, prefix| {
        let key = format!("{prefix}-settings-size");
        let item = add(&sessions, &key, "one").await;
        let bigger = json!({"model": "boss", "pad": "p".repeat(400)});
        let UpdateOutcome::Updated(updated) = sessions
            .update_queued_message(&key, item.id, &json!("one"), Some(&bigger), 1_000)
            .await
            .unwrap()
        else {
            panic!("updated");
        };
        assert_eq!(
            updated.size_bytes,
            5 + i64::try_from(bigger.to_string().len()).unwrap()
        );
        // 設定を渡さない編集は、いまの設定の大きさで数える。
        let UpdateOutcome::Updated(kept) = sessions
            .update_queued_message(&key, item.id, &json!("two!"), None, 1_000)
            .await
            .unwrap()
        else {
            panic!("updated");
        };
        assert_eq!(
            kept.size_bytes,
            6 + i64::try_from(bigger.to_string().len()).unwrap()
        );
        assert_eq!(
            sessions
                .update_queued_message(&key, item.id, &json!("x".repeat(700)), None, 1_000)
                .await
                .unwrap(),
            UpdateOutcome::TooLarge
        );
    })
    .await;
}
