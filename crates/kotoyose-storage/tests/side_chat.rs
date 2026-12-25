//! サイドチャットの行 (`metadata.side_of`) は、会話一覧・検索・件数・未読・エクスポートに出ず、
//! Executions には残る。メモリと PostgreSQL で同じ期待値にする。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行する。
use kotoyose_storage::*;
use serde_json::{Value, json};

async fn each_backend(test: impl AsyncFn(SessionRepository, String)) {
    let owner = || format!("o{}", uuid::Uuid::new_v4().simple());
    test(SessionRepository::new(StoragePool::memory()), owner()).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        init_schema(&pool).await.unwrap();
        let owner = owner();
        test(SessionRepository::new(pool.clone()), owner.clone()).await;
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

async fn add(
    sessions: &SessionRepository,
    owner: &str,
    key: &str,
    prompt: &str,
    metadata: Value,
) -> i64 {
    let id = sessions
        .record_received(InteractionRecord {
            conversation_key: Some(key.into()),
            model: format!("model-{owner}"),
            api_key_name: Some(owner.into()),
            metadata,
            prompt: prompt.into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(
        sessions
            .record_completed(id, "answer", None, None)
            .await
            .unwrap()
    );
    id
}

async fn listed(sessions: &SessionRepository, owner: &str, q: Option<&str>) -> Vec<String> {
    let page = sessions
        .list_session_page(&SessionListQuery {
            limit: 100,
            offset: 0,
            q,
            include_subagents: true,
            owner: Some(owner),
            filter: Default::default(),
        })
        .await
        .unwrap();
    assert_eq!(page.total, page.items.len());
    page.items
        .into_iter()
        .map(|item| item.conversation_key)
        .collect()
}

#[tokio::test]
async fn side_chat_rows_stay_out_of_conversation_views() {
    each_backend(async |sessions, owner| {
        let main = format!("main-{owner}");
        let side = format!("side-{owner}");
        sessions.read_baseline(&owner).await.unwrap();
        add(&sessions, &owner, &main, "main question", json!({})).await;
        add(
            &sessions,
            &owner,
            &side,
            &format!("needle-{owner}"),
            json!({"side_of": main, "turn_origin": "side"}),
        )
        .await;

        assert_eq!(
            listed(&sessions, &owner, None).await,
            std::slice::from_ref(&main)
        );
        assert!(
            listed(&sessions, &owner, Some(&format!("needle-{owner}")))
                .await
                .is_empty()
        );
        let facets = sessions.session_facets(true).await.unwrap();
        let conversations = facets
            .owners
            .iter()
            .find(|facet| facet.name == owner)
            .map(|facet| facet.count);
        assert_eq!(conversations, Some(1));

        let unread: Vec<_> = sessions
            .unread_conversations(&owner)
            .await
            .unwrap()
            .into_iter()
            .map(|unread| unread.conversation_key)
            .collect();
        assert_eq!(unread, std::slice::from_ref(&main));

        let exported = sessions
            .export_page(None, 100, Some(&owner), SessionSubagents::Include)
            .await
            .unwrap();
        assert_eq!(
            exported
                .items
                .iter()
                .map(|row| row.conversation_key.clone().unwrap())
                .collect::<Vec<_>>(),
            std::slice::from_ref(&main)
        );

        // タイトルの自動生成の対象にしない。
        assert!(
            sessions
                .first_eligible_turn(&side, &owner)
                .await
                .unwrap()
                .is_none()
        );

        // 費用が掛かるので、Executions (と Usage の元) には残す。
        let (rows, total) = sessions
            .list_paginated(
                &InteractionListFilter {
                    owners: vec![owner.clone()],
                    include_subagents: true,
                    model: Some(format!("model-{owner}")),
                    ..Default::default()
                },
                10,
                0,
            )
            .await
            .unwrap();
        assert_eq!(total, 2);
        assert!(
            rows.iter()
                .any(|row| row.conversation_key.as_deref() == Some(side.as_str()))
        );
    })
    .await;
}

#[tokio::test]
async fn side_chats_are_found_from_their_parent_until_deleted() {
    each_backend(async |sessions, owner| {
        let main = format!("main-{owner}");
        let side = format!("side-{owner}");
        add(&sessions, &owner, &main, "main", json!({})).await;
        assert!(
            sessions
                .side_chat_keys(&main, &owner)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(sessions.side_parent(&main).await.unwrap(), None);
        add(&sessions, &owner, &side, "q", json!({"side_of": main})).await;
        add(&sessions, &owner, &side, "q2", json!({"side_of": main})).await;
        assert_eq!(
            sessions.side_chat_keys(&main, &owner).await.unwrap(),
            std::slice::from_ref(&side)
        );
        // 別の持ち主からは見えない。
        assert!(
            sessions
                .side_chat_keys(&main, "someone-else")
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            sessions.side_parent(&side).await.unwrap(),
            Some(main.clone())
        );
        sessions.delete_session(&side).await.unwrap();
        assert!(
            sessions
                .side_chat_keys(&main, &owner)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(sessions.side_parent(&side).await.unwrap(), None);
    })
    .await;
}

/// 条件を変えた索引は別の名前で作り、古い定義の索引は残さない (`IF NOT EXISTS` は定義を変えないため)。
#[tokio::test]
async fn postgres_replaces_the_old_session_list_index() {
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return;
    };
    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    init_schema(&pool).await.unwrap();
    let definitions: Vec<(String, String)> = sqlx::query_as(
        "SELECT indexname::text, indexdef FROM pg_indexes
         WHERE schemaname='kotoyose' AND indexname LIKE 'idx_interactions_session_list%'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(definitions.len(), 1, "{definitions:?}");
    assert_eq!(definitions[0].0, "idx_interactions_session_list_v2");
    assert!(definitions[0].1.contains("is_side"), "{definitions:?}");
}
