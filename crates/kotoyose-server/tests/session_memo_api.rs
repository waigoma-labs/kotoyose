//! `/admin/chat/memo/{key}` (会話ごとのやることメモ) の管理 API。
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use kotoyose_domain::ConfigV2;
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::{InteractionRecord, MemoChange, MemoWriter, StoragePool};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const URL: &str = "/admin/chat/memo/conv";

fn state(password: Option<&str>) -> Arc<AppState> {
    AppState::new(
        ConfigV2::default(),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", password.map(str::to_owned)),
        None,
    )
}

async fn conversation(state: &AppState, key: &str) {
    state
        .sessions
        .record_received(InteractionRecord {
            conversation_key: Some(key.into()),
            api_key_name: Some("admin".into()),
            ..Default::default()
        })
        .await
        .unwrap();
}

async fn ready() -> Arc<AppState> {
    let state = state(None);
    conversation(&state, "conv").await;
    state
}

async fn send(
    state: &Arc<AppState>,
    method: &str,
    path: &str,
    body: Option<Value>,
    csrf: bool,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("http://localhost{path}"));
    if csrf {
        builder = builder
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1");
    }
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    let response = build_router(state.clone())
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value =
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)));
    (status, value)
}

async fn call(
    state: &Arc<AppState>,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    send(state, method, path, body, true).await
}

async fn get(state: &Arc<AppState>) -> Value {
    let (status, value) = call(state, "GET", URL, None).await;
    assert_eq!(status, 200, "{value}");
    value
}

#[tokio::test]
async fn the_user_adds_edits_and_removes_any_item() {
    let state = ready().await;
    assert_eq!(get(&state).await, json!({"items": [], "open": 0}));
    // agent が書いた項目も、利用者は全部変えられる。
    state
        .sessions
        .change_memo(
            "conv",
            MemoWriter::Agent {
                turn_id: Some("turn"),
            },
            MemoChange {
                add: vec![kotoyose_storage::MemoAdd {
                    kind: kotoyose_storage::MemoKind::Todo,
                    text: "from the agent".into(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    let (status, added) = call(
        &state,
        "POST",
        URL,
        Some(json!({"kind": "note", "text": " from  me "})),
    )
    .await;
    assert_eq!(status, 200, "{added}");
    assert_eq!(added, get(&state).await);
    assert_eq!(added["open"], 2);
    assert_eq!(added["items"][0]["turn_id"], "turn");
    assert_eq!(added["items"][1]["author"], "user");
    assert_eq!(added["items"][1]["text"], "from me");
    assert_eq!(added["items"][1]["turn_id"], Value::Null);
    let agent = added["items"][0]["id"].as_str().unwrap().to_owned();
    let mine = added["items"][1]["id"].as_str().unwrap().to_owned();

    let (status, edited) = call(
        &state,
        "PATCH",
        &format!("{URL}/{agent}"),
        Some(json!({"kind": "decision", "text": "edited", "status": "done"})),
    )
    .await;
    assert_eq!(status, 200, "{edited}");
    assert_eq!(edited, get(&state).await);
    assert_eq!(edited["open"], 1);
    assert_eq!(edited["items"][0]["kind"], "decision");
    assert_eq!(edited["items"][0]["text"], "edited");
    assert_eq!(edited["items"][0]["status"], "done");

    // `done` は項目の ID と取り違えない。
    let (status, cleared) = call(&state, "DELETE", &format!("{URL}/done"), None).await;
    assert_eq!(status, 200, "{cleared}");
    assert_eq!(cleared, get(&state).await);
    assert_eq!(cleared["items"].as_array().unwrap().len(), 1);
    assert_eq!(cleared["items"][0]["id"], mine);

    let (status, removed) = call(&state, "DELETE", &format!("{URL}/{mine}"), None).await;
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed, json!({"items": [], "open": 0}));
}

#[tokio::test]
async fn writes_need_the_csrf_mark_and_every_call_needs_an_admin() {
    let state = ready().await;
    let body = json!({"kind": "todo", "text": "x"});
    let (_, added) = call(&state, "POST", URL, Some(body.clone())).await;
    let id = added["items"][0]["id"].as_str().unwrap();
    for (method, path, body) in [
        ("POST", URL.to_owned(), Some(body.clone())),
        (
            "PATCH",
            format!("{URL}/{id}"),
            Some(json!({"status": "done"})),
        ),
        ("DELETE", format!("{URL}/{id}"), None),
        ("DELETE", format!("{URL}/done"), None),
    ] {
        let (status, value) = send(&state, method, &path, body, false).await;
        assert_eq!(status, 403, "{method} {path}: {value}");
    }
    assert_eq!(get(&state).await, added);

    let locked = self::state(Some("password"));
    conversation(&locked, "conv").await;
    let (status, _) = call(&locked, "GET", URL, None).await;
    assert_eq!(status, 401);
    let (status, _) = call(&locked, "POST", URL, Some(body)).await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn bad_input_is_422_missing_is_404_and_a_full_memo_is_409() {
    let state = ready().await;
    for body in [
        json!({"kind": "todo", "text": "  "}),
        json!({"kind": "todo", "text": "x".repeat(501)}),
        json!({"kind": "idea", "text": "x"}),
        json!({"text": "x"}),
    ] {
        let (status, value) = call(&state, "POST", URL, Some(body.clone())).await;
        assert_eq!(status, 422, "{body}: {value}");
    }
    let (status, _) = call(&state, "GET", "/admin/chat/memo/%20", None).await;
    assert_eq!(status, 422);
    for (method, path, body) in [
        ("GET", "/admin/chat/memo/gone".to_owned(), None),
        (
            "POST",
            "/admin/chat/memo/gone".to_owned(),
            Some(json!({"kind": "todo", "text": "x"})),
        ),
        ("DELETE", "/admin/chat/memo/gone/done".to_owned(), None),
        (
            "PATCH",
            format!("{URL}/memo_missing"),
            Some(json!({"status": "done"})),
        ),
        ("DELETE", format!("{URL}/memo_missing"), None),
    ] {
        let (status, value) = call(&state, method, &path, body).await;
        assert_eq!(status, 404, "{method} {path}: {value}");
    }
    let mut first = String::new();
    for _ in 0..100 {
        let (status, value) = call(
            &state,
            "POST",
            URL,
            Some(json!({"kind": "todo", "text": "x"})),
        )
        .await;
        assert_eq!(status, 200);
        first = value["items"][0]["id"].as_str().unwrap().to_owned();
    }
    let (status, value) = call(
        &state,
        "POST",
        URL,
        Some(json!({"kind": "todo", "text": "x"})),
    )
    .await;
    assert_eq!(status, 409, "{value}");
    assert!(value["detail"].as_str().unwrap().contains("100"), "{value}");
    call(
        &state,
        "PATCH",
        &format!("{URL}/{first}"),
        Some(json!({"status": "done"})),
    )
    .await;
    call(
        &state,
        "POST",
        URL,
        Some(json!({"kind": "todo", "text": "x"})),
    )
    .await;
    let (status, _) = call(
        &state,
        "PATCH",
        &format!("{URL}/{first}"),
        Some(json!({"status": "open"})),
    )
    .await;
    assert_eq!(status, 409);
}

#[tokio::test]
async fn a_slashed_conversation_key_is_one_segment_and_deletion_removes_the_memo() {
    let state = state(None);
    conversation(&state, "team:p/t").await;
    let path = "/admin/chat/memo/team:p%2Ft";
    let (status, added) = call(
        &state,
        "POST",
        path,
        Some(json!({"kind": "todo", "text": "x"})),
    )
    .await;
    assert_eq!(status, 200, "{added}");
    state.sessions.delete_session("team:p/t").await.unwrap();
    assert_eq!(call(&state, "GET", path, None).await.0, 404);
    conversation(&state, "team:p/t").await;
    let (_, value) = call(&state, "GET", path, None).await;
    assert_eq!(value, json!({"items": [], "open": 0}));
}
