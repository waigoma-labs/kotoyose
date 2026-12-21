//! 道具の出力に NUL (U+0000) が混ざった turn が、保存に成功して完了すること。
//! PostgreSQL は NUL を持てないので、保存の直前で U+2400 に置き換わる。
use super::*;

#[tokio::test]
async fn turn_with_nul_in_tool_output_is_persisted_and_completes() {
    check(StoragePool::memory()).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        check(StoragePool::connect(Some(&url)).await.unwrap()).await;
    }
}

async fn check(pool: StoragePool) {
    let mut config = config();
    config.aliases.get_mut("fast").unwrap().model = "nul-output".into();
    let state = AppState::with_drivers(
        config,
        None,
        pool,
        AdminAuthConfig::new("admin", None),
        None,
        HashMap::from([(
            "local".into(),
            Arc::new(Mock {
                approval: false,
                dropped: Arc::default(),
            }) as Arc<dyn AgentDriver>,
        )]),
    );
    let app = build_router(state.clone());
    let key = uuid::Uuid::new_v4().to_string();
    let mut req = chat("/admin/chat/completions", "fast", true, None);
    req.headers_mut()
        .insert("x-conversation-key", key.parse().unwrap());
    let response = send(&app, req).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8_lossy(&body);
    assert!(!body.contains("storage_error"), "{body}");

    let detail = state
        .sessions
        .get_session_detail(&key, None, None, Some("admin"))
        .await
        .unwrap()
        .unwrap();
    let row = &detail.interactions[0];
    assert_eq!(row.status, "completed");
    assert_eq!(row.response.as_deref(), Some("answer \u{2400} text"));
    let events = state.sessions.list_events(row.id).await.unwrap();
    let call = events.iter().find(|e| e.kind == "tool_call").unwrap();
    let payload = call.payload.as_ref().unwrap();
    assert_eq!(payload["title"], "tail \u{2400} file");
    assert_eq!(payload["input"]["k\u{2400}"], "v\u{2400}");
    let result = events.iter().find(|e| e.kind == "tool_result").unwrap();
    let payload = result.payload.as_ref().unwrap();
    assert_eq!(payload["summary"], "out \u{2400} put");
    assert_eq!(payload["output"]["text"], "bin\u{2400}ary");
    assert!(events.iter().all(|e| {
        !serde_json::to_string(&e.payload)
            .unwrap()
            .contains("\\u0000")
    }));
}
