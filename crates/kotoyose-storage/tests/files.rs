//! 添付ファイルの台帳はメモリと PostgreSQL で同じ結果になる。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行する。
use chrono::{DateTime, Duration, Utc};
use kotoyose_storage::{
    DeleteFile, EnqueueOutcome, FileRecord, FileState, HOST_MACHINE, InteractionRecord,
    QueueLimits, SessionRepository, StoragePool, init_schema,
};
use serde_json::json;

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
        repo.copy_file_links(&first, &second).await.unwrap();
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
            repo.delete_file("admin", &a).await.unwrap(),
            DeleteFile::Linked
        );
        assert_eq!(
            repo.delete_file("other", &a).await.unwrap(),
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
            .expire_files(now - Duration::days(7), now - Duration::hours(24), &[])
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
            ids(&repo.remove_receiving_files().await.unwrap()),
            vec![receiving.clone()]
        );
        assert!(matches!(
            repo.delete_file("admin", &kept).await.unwrap(),
            DeleteFile::Deleted(row) if row.id == kept
        ));
    }
}
