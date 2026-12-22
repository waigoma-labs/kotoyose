//! 添付ファイルの台帳はメモリと PostgreSQL で同じ結果になる。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行する。
use chrono::{DateTime, Duration, Utc};
use kotoyose_storage::{
    DeleteFile, EnqueueOutcome, FileRecord, FileState, HOST_MACHINE, InteractionRecord,
    QueueLimits, SessionRepository, StoragePool, init_schema,
};
use serde_json::json;

const INBOX: &str = "inbox";

/// 期限と合計は表の全体を対象にするので、この試験は 1 本にまとめて順に確かめる。
async fn repositories() -> Vec<SessionRepository> {
    let mut all = vec![SessionRepository::new(StoragePool::memory())];
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        init_schema(&pool).await.unwrap();
        sqlx::query("DELETE FROM kotoyose.files")
            .execute(&pool)
            .await
            .unwrap();
        all.push(SessionRepository::new(StoragePool::from(pool)));
    }
    all
}

fn record(id: &str, size: i64, machine: &str, state: FileState, at: DateTime<Utc>) -> FileRecord {
    FileRecord {
        id: id.into(),
        owner: "admin".into(),
        name: format!("{id}.zip"),
        size,
        sha256: None,
        state,
        machine: machine.into(),
        identity: String::new(),
        direct: false,
        inbox: INBOX.into(),
        path: None,
        created_at: at,
        last_used_at: at,
    }
}

fn ids(rows: &[FileRecord]) -> Vec<String> {
    let mut ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    ids.sort();
    ids
}

async fn conversation(repo: &SessionRepository, key: &str) {
    repo.record_received(InteractionRecord {
        conversation_key: Some(key.into()),
        model: "m".into(),
        ..Default::default()
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn the_ledger_behaves_the_same_in_memory_and_postgres() {
    for repo in repositories().await {
        let run = uuid::Uuid::new_v4().simple().to_string();
        let name = |suffix: &str| format!("{suffix}-{run}");
        // PostgreSQL の timestamptz はマイクロ秒まで。
        let now = DateTime::from_timestamp_micros(Utc::now().timestamp_micros()).unwrap();
        let old = now - Duration::days(30);
        let (a, b, child, receiving) = (name("a"), name("b"), name("child"), name("recv"));

        // 合計の上限は Host に実体がある行の予約した size で数える。
        let insert = async |row: FileRecord| repo.insert_file(&row, 100).await.unwrap();
        assert!(insert(record(&a, 40, HOST_MACHINE, FileState::Receiving, now)).await);
        // Child が受け取り終えたものは数えない。
        assert!(insert(record(&child, 90, "child:win", FileState::Ready, now)).await);
        assert!(!insert(record(&b, 61, HOST_MACHINE, FileState::Receiving, now)).await);
        assert!(insert(record(&b, 60, "child:win", FileState::Delivering, now)).await);
        assert!(
            !insert(record(
                &name("c"),
                1,
                HOST_MACHINE,
                FileState::Receiving,
                now
            ))
            .await
        );

        assert!(repo.get_file("other", &a).await.unwrap().is_none());
        assert!(
            repo.complete_file(&a, "hash", "/inbox/a/a.zip", now)
                .await
                .unwrap()
        );
        assert!(
            !repo
                .complete_file(&a, "again", "/elsewhere", now)
                .await
                .unwrap()
        );
        let row = repo.get_file("admin", &a).await.unwrap().unwrap();
        assert_eq!(row.state, FileState::Ready);
        assert_eq!(row.sha256.as_deref(), Some("hash"));
        assert_eq!(row.path.as_deref(), Some("/inbox/a/a.zip"));

        // 結び付けと、会話の削除。
        let (first, second) = (name("first"), name("second"));
        conversation(&repo, &first).await;
        assert!(repo.link_file(&first, &a, now).await.unwrap());
        assert!(repo.link_file(&first, &a, now).await.unwrap());
        assert!(repo.link_file(&first, &b, now).await.unwrap());
        assert!(!repo.link_file(&first, "missing", now).await.unwrap());
        // 結び付いただけのものは「送った」に数えず、分岐にも写さない。
        assert!(repo.sent_files(&first).await.unwrap().is_empty());
        let empty = name("empty");
        repo.copy_file_links(&first, &empty).await.unwrap();
        assert!(repo.conversation_files(&empty).await.unwrap().is_empty());
        repo.record_received(InteractionRecord {
            conversation_key: Some(first.clone()),
            model: "m".into(),
            metadata: serde_json::json!({"attached_files": [{"id": a}, {"id": b}]}),
            ..Default::default()
        })
        .await
        .unwrap();
        assert_eq!(repo.sent_files(&first).await.unwrap().len(), 2);
        repo.copy_file_links(&first, &second).await.unwrap();
        assert_eq!(repo.sent_files(&second).await.unwrap().len(), 2);
        repo.link_file(&second, &child, now).await.unwrap();
        assert_eq!(
            ids(&repo.conversation_files(&second).await.unwrap()),
            ids(&[
                record(&a, 0, "", FileState::Ready, now),
                record(&b, 0, "", FileState::Ready, now),
                record(&child, 0, "", FileState::Ready, now)
            ])
        );
        assert_eq!(
            repo.delete_file("admin", &a, INBOX).await.unwrap(),
            DeleteFile::Linked
        );
        assert_eq!(
            repo.delete_file("other", &a, INBOX).await.unwrap(),
            DeleteFile::NotFound
        );
        // もう一方の会話が使っている間は残る。
        let deleted = repo.delete_session_with_files(&first).await.unwrap();
        assert!(deleted.files.is_empty());
        assert!(repo.conversation_files(&first).await.unwrap().is_empty());
        let deleted = repo.delete_session_with_files(&second).await.unwrap();
        assert_eq!(
            ids(&deleted.files),
            ids(&[
                record(&a, 0, "", FileState::Ready, now),
                record(&b, 0, "", FileState::Ready, now),
                record(&child, 0, "", FileState::Ready, now)
            ])
        );
        assert!(repo.get_file("admin", &a).await.unwrap().is_none());

        // 期限。
        let [unlinked, linked_old, linked_fresh, queued, kept] =
            ["unlinked", "linked-old", "linked-new", "queued", "kept"].map(name);
        for (id, at) in [
            (&unlinked, old),
            (&linked_old, old),
            (&linked_fresh, now - Duration::days(2)),
            (&queued, old),
            (&kept, old),
        ] {
            assert!(insert(record(id, 1, HOST_MACHINE, FileState::Ready, at)).await);
        }
        let (idle, waiting) = (name("idle"), name("waiting"));
        repo.link_file(&idle, &linked_old, old).await.unwrap();
        repo.link_file(&idle, &linked_fresh, now - Duration::days(2))
            .await
            .unwrap();
        repo.link_file(&waiting, &queued, old).await.unwrap();
        conversation(&repo, &waiting).await;
        let outcome = repo
            .enqueue_message(
                &waiting,
                &json!("later"),
                &json!({}),
                QueueLimits {
                    max_items: 10,
                    max_bytes: 1_000_000,
                    max_images: 10,
                },
            )
            .await
            .unwrap();
        assert!(matches!(outcome, EnqueueOutcome::Added(_)));
        let expired = repo
            .expire_files(
                INBOX,
                now - Duration::days(7),
                now - Duration::hours(24),
                std::slice::from_ref(&kept),
            )
            .await
            .unwrap();
        assert_eq!(
            ids(&expired),
            ids(&[
                record(&unlinked, 0, "", FileState::Ready, now),
                record(&linked_old, 0, "", FileState::Ready, now)
            ])
        );
        assert_eq!(
            repo.file_ids().await.unwrap(),
            [&linked_fresh, &queued, &kept]
                .into_iter()
                .cloned()
                .collect()
        );
        // 使ったことにすると期限が延びる。
        repo.touch_files(std::slice::from_ref(&kept), now)
            .await
            .unwrap();
        let expired = repo
            .expire_files(
                INBOX,
                now - Duration::days(7),
                now - Duration::hours(24),
                &[],
            )
            .await
            .unwrap();
        assert!(expired.is_empty(), "{:?}", ids(&expired));

        // 起動時は受け取り中の行だけ消える。
        assert!(
            insert(record(
                &receiving,
                1,
                HOST_MACHINE,
                FileState::Receiving,
                now
            ))
            .await
        );
        assert_eq!(
            ids(&repo.remove_receiving_files(INBOX, &[]).await.unwrap()),
            vec![receiving.clone()]
        );
        assert!(matches!(
            repo.delete_file("admin", &kept, INBOX).await.unwrap(),
            DeleteFile::Deleted(row) if row.id == kept
        ));
    }
}

/// 合計・取り消し・期限・起動時の削除は、指定した置き場の行だけを対象にする。
#[tokio::test]
async fn rows_of_another_inbox_are_left_alone() {
    for repo in repositories().await {
        let run = uuid::Uuid::new_v4().to_string();
        assert!(!repo.has_file_inbox(&run).await.unwrap());
        for _ in 0..2 {
            repo.register_file_inbox(&run).await.unwrap();
        }
        assert!(repo.has_file_inbox(&run).await.unwrap());

        let now = Utc::now();
        let old = now - Duration::days(30);
        let other = format!("other-{run}");
        let [theirs, half, mine, kept] =
            ["theirs", "half", "mine", "kept"].map(|name| format!("{name}-{run}"));
        let row = |id: &str, state, inbox: &str| FileRecord {
            inbox: inbox.into(),
            ..record(id, 60, HOST_MACHINE, state, old)
        };
        assert!(
            repo.insert_file(&row(&theirs, FileState::Ready, &other), 100)
                .await
                .unwrap()
        );
        assert!(
            repo.insert_file(&row(&half, FileState::Receiving, &other), 200)
                .await
                .unwrap()
        );
        // 合計は置き場ごとに数える。
        assert!(
            repo.insert_file(&row(&mine, FileState::Receiving, INBOX), 100)
                .await
                .unwrap()
        );
        assert!(
            !repo
                .insert_file(&row(&kept, FileState::Ready, INBOX), 100)
                .await
                .unwrap()
        );
        assert!(
            repo.insert_file(&row(&kept, FileState::Receiving, INBOX), 200)
                .await
                .unwrap()
        );
        assert_eq!(
            repo.get_file("admin", &theirs)
                .await
                .unwrap()
                .unwrap()
                .inbox,
            other
        );

        assert_eq!(
            repo.delete_file("admin", &theirs, INBOX).await.unwrap(),
            DeleteFile::NotFound
        );
        // `keep` の受け取り中と、別の置き場の受け取り中は残る。
        assert_eq!(
            ids(&repo
                .remove_receiving_files(INBOX, std::slice::from_ref(&kept))
                .await
                .unwrap()),
            vec![mine.clone()]
        );
        let expired = repo.expire_files(INBOX, now, now, &[]).await.unwrap();
        assert_eq!(ids(&expired), vec![kept.clone()]);
        for id in [&theirs, &half] {
            assert!(repo.get_file("admin", id).await.unwrap().is_some());
        }
        // 後の試験の合計と期限に残さない。
        let expired = repo.expire_files(&other, now, now, &[]).await.unwrap();
        assert_eq!(expired.len(), 2);
    }
}

/// 項目の挿入と結び付けは、両方成るか、どちらも起きない。
#[tokio::test]
async fn a_queued_item_and_its_links_are_written_together_or_not_at_all() {
    for repo in repositories().await {
        let run = uuid::Uuid::new_v4().to_string();
        let [first, second] = ["first", "second"].map(|name| format!("{name}-{run}"));
        let key = format!("queue-{run}");
        let now = Utc::now();
        for id in [&first, &second] {
            assert!(
                repo.insert_file(&record(id, 1, "child:win", FileState::Ready, now), 100)
                    .await
                    .unwrap()
            );
        }
        let limits = QueueLimits {
            max_items: 1,
            max_bytes: 1_000_000,
            max_images: 10,
        };
        let enqueue = async |files: Vec<String>| {
            repo.enqueue_message_with_files(&key, &json!("go"), &json!({}), limits, &files)
                .await
                .unwrap()
        };
        let linked = async || ids(&repo.conversation_files(&key).await.unwrap());

        conversation(&repo, &key).await;
        // 1 つでも行が無ければ、項目も残りの結び付きも残さない。
        let outcome = enqueue(vec![first.clone(), format!("missing-{run}")]).await;
        assert_eq!(outcome, EnqueueOutcome::FileGone);
        assert!(repo.queue_snapshot(&key).await.unwrap().items.is_empty());
        assert!(linked().await.is_empty());

        assert!(matches!(
            enqueue(vec![first.clone()]).await,
            EnqueueOutcome::Added(_)
        ));
        assert_eq!(linked().await, std::slice::from_ref(&first));
        // 上限で断られた項目のファイルは結び付かない。
        assert_eq!(enqueue(vec![second.clone()]).await, EnqueueOutcome::TooMany);
        assert_eq!(linked().await, std::slice::from_ref(&first));
        assert_eq!(repo.queue_snapshot(&key).await.unwrap().items.len(), 1);
    }
}

#[tokio::test]
async fn links_of_a_conversation_that_never_started_are_removed() {
    for repo in repositories().await {
        let run = uuid::Uuid::new_v4().to_string();
        let [first, second] = ["first", "second"].map(|name| format!("{name}-{run}"));
        let now = Utc::now();
        for id in [&first, &second] {
            assert!(
                repo.insert_file(&record(id, 1, "child:win", FileState::Ready, now), 100)
                    .await
                    .unwrap()
            );
        }
        let (absent, started) = (format!("absent-{run}"), format!("started-{run}"));
        conversation(&repo, &started).await;
        for key in [&absent, &started] {
            for id in [&first, &second] {
                assert!(repo.link_file(key, id, now).await.unwrap());
            }
            repo.unlink_absent_conversation(key, std::slice::from_ref(&first))
                .await
                .unwrap();
        }
        // 外すのは渡した id だけ。始まった会話は何も外さない。ファイルは残る。
        assert_eq!(
            ids(&repo.conversation_files(&absent).await.unwrap()),
            std::slice::from_ref(&second)
        );
        assert_eq!(
            ids(&repo.conversation_files(&started).await.unwrap()),
            [first.clone(), second.clone()]
        );
        assert!(repo.get_file("admin", &first).await.unwrap().is_some());
    }
}

#[tokio::test]
async fn the_parent_of_a_delegated_conversation_comes_from_its_first_record() {
    for repo in repositories().await {
        let run = uuid::Uuid::new_v4().to_string();
        let child = format!("child-{run}");
        let owner = format!("owner-{run}");
        let now = Utc::now();
        let insert = async |metadata: serde_json::Value, age: i64| {
            repo.record_received(InteractionRecord {
                conversation_key: Some(child.clone()),
                api_key_name: Some(owner.clone()),
                model: "m".into(),
                metadata,
                received_at: now - Duration::minutes(age),
                ..Default::default()
            })
            .await
            .unwrap();
        };
        assert_eq!(repo.delegation_parent(&owner, &child).await.unwrap(), None);
        // 子の会話を人が続けた行には親が無い。
        insert(json!({}), 3).await;
        insert(json!({"parent_conversation_key": "first"}), 2).await;
        insert(json!({"parent_conversation_key": "later"}), 1).await;
        assert_eq!(
            repo.delegation_parent(&owner, &child)
                .await
                .unwrap()
                .as_deref(),
            Some("first")
        );
        assert_eq!(repo.delegation_parent("other", &child).await.unwrap(), None);
        repo.delete_session(&child).await.unwrap();
        assert_eq!(repo.delegation_parent(&owner, &child).await.unwrap(), None);
    }
}

#[tokio::test]
async fn delivery_states_move_the_same_in_memory_and_postgres() {
    for repo in repositories().await {
        let run = uuid::Uuid::new_v4().simple().to_string();
        let now = DateTime::from_timestamp_micros(Utc::now().timestamp_micros()).unwrap();
        let inbox = format!("inbox-{run}");
        let [sent, cut, kept] = ["sent", "cut", "kept"].map(|name| format!("{name}-{run}"));
        for id in [&sent, &cut, &kept] {
            let mut row = record(id, 1, "child:win", FileState::Receiving, now);
            row.inbox = inbox.clone();
            assert!(repo.insert_file(&row, u64::MAX >> 1).await.unwrap());
            assert!(
                repo.complete_file(id, "hash", "/host/a.zip", now)
                    .await
                    .unwrap()
            );
        }
        let state = async |id: &str| repo.get_file("admin", id).await.unwrap().unwrap().state;
        assert_eq!(state(&sent).await, FileState::Delivering);

        assert!(
            repo.file_delivered(&sent, "/child/a.zip", now)
                .await
                .unwrap()
        );
        assert!(
            !repo
                .file_delivered(&sent, "/child/b.zip", now)
                .await
                .unwrap()
        );
        assert!(!repo.file_delivered("missing", "/child", now).await.unwrap());
        let row = repo.get_file("admin", &sent).await.unwrap().unwrap();
        assert_eq!(row.state, FileState::Ready);
        assert_eq!(row.path.as_deref(), Some("/child/a.zip"));
        let delivered = repo.delivered_file_ids(&inbox).await.unwrap();
        assert!(delivered.iter().eq([&sent]));

        repo.fail_delivering_files(&inbox, std::slice::from_ref(&kept))
            .await
            .unwrap();
        assert_eq!(state(&sent).await, FileState::Ready);
        assert_eq!(state(&cut).await, FileState::Failed);
        assert_eq!(state(&kept).await, FileState::Delivering);
        let retry = async || {
            repo.set_file_state(&cut, FileState::Failed, FileState::Delivering)
                .await
                .unwrap()
        };
        assert!(retry().await);
        assert!(!retry().await);

        // Child が失くした行は実体がどこにも無く、Host の合計の上限に数えない。
        repo.file_lost(&sent).await.unwrap();
        repo.file_lost(&cut).await.unwrap();
        let row = repo.get_file("admin", &sent).await.unwrap().unwrap();
        assert!(row.is_lost() && !row.holds_host_copy(), "{row:?}");
        assert_eq!(state(&cut).await, FileState::Delivering);
        let mut more = record(&format!("more-{run}"), 1, "host", FileState::Receiving, now);
        more.inbox = inbox.clone();
        // `cut` と `kept` の 2 バイトだけが残る。
        assert!(repo.insert_file(&more, 3).await.unwrap());
    }
}
