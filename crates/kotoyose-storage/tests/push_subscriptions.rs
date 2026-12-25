//! Web Push の購読 (`push_subscriptions`) を、メモリと PostgreSQL で同じ期待値で確かめる。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行する。
use kotoyose_storage::*;

fn new(name: &str, device: &str) -> NewPushSubscription {
    NewPushSubscription {
        id: format!("id-{name}"),
        endpoint: format!("https://fcm.googleapis.com/fcm/send/{name}"),
        p256dh: format!("p256dh-{name}"),
        auth: format!("auth-{name}"),
        device: device.into(),
    }
}

async fn check(store: PushSubscriptionStore) {
    let run = uuid::Uuid::new_v4().simple().to_string();
    let name = |n: usize| format!("{run}-{n:02}");
    assert_eq!(store.count().await.unwrap(), 0);

    let first = store
        .register(new(&name(0), "Phone"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.device, "Phone");
    assert!(first.last_success_at.is_none());
    store.mark_success(&first.id).await.unwrap();

    // 同じ endpoint の再登録は上書き。件数は増えず、作成日時と成功の記録は残る。
    let mut again = new(&name(0), "Renamed");
    again.auth = "changed".into();
    let again = store.register(again).await.unwrap().unwrap();
    assert_eq!(
        (again.id.as_str(), again.auth.as_str()),
        (first.id.as_str(), "changed")
    );
    assert_eq!(again.created_at, first.created_at);
    assert!(again.last_success_at.is_some());
    assert_eq!(store.count().await.unwrap(), 1);

    for n in 1..PUSH_SUBSCRIPTIONS_MAX {
        assert!(
            store
                .register(new(&name(n), "Other"))
                .await
                .unwrap()
                .is_some()
        );
    }
    assert!(
        store
            .register(new(&name(99), "Over"))
            .await
            .unwrap()
            .is_none()
    );
    // 上限でも、登録済みの端末の上書きはできる。
    assert!(
        store
            .register(new(&name(1), "Again"))
            .await
            .unwrap()
            .is_some()
    );

    let listed = store.list().await.unwrap();
    assert_eq!(listed.len(), PUSH_SUBSCRIPTIONS_MAX);
    assert_eq!(listed[0].id, first.id, "oldest first");
    assert_eq!(
        store.get(&first.id).await.unwrap().unwrap().device,
        "Renamed"
    );
    assert!(store.get("unknown").await.unwrap().is_none());

    for row in listed {
        assert!(store.delete(&row.id).await.unwrap());
    }
    assert!(!store.delete(&first.id).await.unwrap());
    assert_eq!(store.count().await.unwrap(), 0);
}

#[tokio::test]
async fn memory() {
    check(PushSubscriptionStore::new(StoragePool::memory())).await;
}

#[tokio::test]
async fn postgres() {
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return;
    };
    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    init_schema(&pool).await.unwrap();
    check(PushSubscriptionStore::new(pool)).await;
}
