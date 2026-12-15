//! bridge の alias で turn を始めたとき、turn ごとのトークンが発行され、ストリームと同じ寿命で失効する。
use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use kotoyose_domain::{ConfigV2, TurnEvent};
use kotoyose_runtime::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;
use tower::ServiceExt;

const CONFIG: &str = "version: 2
connections:
  nv:
    driver: openai
    provider: nvidia
    data_policy: training_allowed
    auth: {kind: api_key, base_url: 'https://example.invalid/v1', secret: nv-key}
  nv-claude: {driver: claude, auth: {kind: bridge, connection: nv}}
aliases:
  glm: {connection: nv-claude, model: glm-5.4}
";

/// 起動時に受け取った (トークン, ツール, モデル)。
type Launch = (Option<String>, Option<Vec<String>>, String);

/// 受け取った turn を記録し、合図があるまで終わらない。
struct Recorder {
    seen: Mutex<Vec<Launch>>,
    release: Arc<Notify>,
}

#[async_trait]
impl AgentDriver for Recorder {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        self.seen.lock().unwrap().push((
            req.resolved_secret.clone(),
            req.claude_tools.clone(),
            req.model.clone(),
        ));
        let release = self.release.clone();
        Ok(Box::pin(async_stream::stream! {
            yield TurnEvent::TextDelta { text: "hi".into(), block: None };
            yield TurnEvent::Usage {
                prompt_tokens: 1, completion_tokens: 1, cache_read_tokens: 0,
                input_includes_cache: false, cache_read_unknown: false, cache_write_tokens: 0,
                cost_usd: None, context_tokens: Some(2), context_window: None,
            };
            release.notified().await;
            yield TurnEvent::Done { runtime_session_id: None, finish_reason: "stop".into() };
        }))
    }
}

fn state(bound: bool) -> (Arc<AppState>, Arc<Recorder>, Router) {
    let driver = Arc::new(Recorder {
        seen: Mutex::default(),
        release: Arc::new(Notify::new()),
    });
    let drivers: HashMap<String, Arc<dyn AgentDriver>> =
        HashMap::from([("nv-claude".into(), driver.clone() as Arc<dyn AgentDriver>)]);
    let state = AppState::with_drivers(
        ConfigV2::from_yaml_str(CONFIG).expect("config"),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
        drivers,
    );
    if bound {
        state.set_self_url("127.0.0.1:8099".parse().unwrap());
    }
    let app = build_router(state.clone());
    (state, driver, app)
}

fn chat(extra: &[(&'static str, &str)]) -> Request<Body> {
    let body =
        json!({"model": "glm", "stream": true, "messages": [{"role": "user", "content": "hi"}]});
    let mut request = Request::builder()
        .method("POST")
        .uri("http://localhost/admin/chat/completions")
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1")
        .header("content-type", "application/json")
        .header("x-conversation-key", "bridge")
        .body(Body::from(body.to_string()))
        .expect("request");
    for (name, value) in extra {
        request.headers_mut().insert(*name, value.parse().unwrap());
    }
    request
}

async fn wait_for_driver(driver: &Recorder) -> (String, Option<Vec<String>>, String) {
    for _ in 0..200 {
        if let Some((secret, tools, model)) = driver.seen.lock().unwrap().first().cloned() {
            return (secret.expect("token"), tools, model);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("driver was not started");
}

async fn wait_revoked(state: &AppState, token: &str) {
    for _ in 0..200 {
        if !state.bridge_token_alive(token) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("token still alive");
}

fn assert_launch(seen: &(String, Option<Vec<String>>, String)) {
    assert!(seen.0.starts_with("kyb_"), "{}", seen.0);
    assert_eq!(
        seen.1.as_deref(),
        Some(&["Read", "Edit", "Write", "Bash", "Glob", "Grep"].map(String::from)[..])
    );
    assert_eq!(seen.2, "glm-5.4");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_bridge_turn_issues_a_token_for_the_turn_only() {
    let (state, driver, app) = state(true);
    let response = app
        .clone()
        .oneshot(chat(&[
            ("x-kotoyose-detach", "1"),
            ("x-kotoyose-events", "1"),
        ]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = wait_for_driver(&driver).await;
    assert_launch(&seen);
    assert!(state.bridge_token_alive(&seen.0));
    driver.release.notify_one();
    wait_revoked(&state, &seen.0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attached_turn_keeps_the_token_until_the_stream_ends() {
    let (state, driver, app) = state(true);
    // 接続したままの turn。応答は turn が終わるまで返らない。
    let request = tokio::spawn({
        let app = app.clone();
        async move { app.oneshot(chat(&[])).await.unwrap() }
    });
    let seen = wait_for_driver(&driver).await;
    assert_launch(&seen);
    assert!(state.bridge_token_alive(&seen.0));
    driver.release.notify_one();
    let response = tokio::time::timeout(Duration::from_secs(5), request)
        .await
        .expect("turn ends")
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response.into_body().collect().await.unwrap();
    wait_revoked(&state, &seen.0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bridge_turn_before_listening_is_not_ready() {
    let (_state, driver, app) = state(false);
    let response = app.clone().oneshot(chat(&[])).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(
        body.to_string().contains("bridge endpoint is not ready"),
        "{body}"
    );
    assert!(driver.seen.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aborting_the_turn_revokes_the_token() {
    let (state, driver, app) = state(true);
    let request = tokio::spawn({
        let app = app.clone();
        async move { app.oneshot(chat(&[])).await }
    });
    let seen = wait_for_driver(&driver).await;
    assert!(state.bridge_token_alive(&seen.0));
    // 途中で切る (ストリームを drop する)。駆動側はまだ止まっている。
    request.abort();
    let _ = request.await;
    wait_revoked(&state, &seen.0).await;
}
