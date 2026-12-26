//! bridge の alias で turn を始めたとき、turn ごとのトークンが発行され、ストリームと同じ寿命で失効する。
use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, State},
    http::{HeaderMap, Request, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use http_body_util::BodyExt;
use kotoyose_domain::{
    ApiKeyEntry, AuthConfig, ConfigV2, Connection, DataPolicy, Driver, Placement, TurnEvent,
};
use kotoyose_runtime::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::{SecretStore, StoragePool};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::SocketAddr,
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
  nv-safe:
    driver: openai
    provider: nvidia
    data_policy: no_training
    auth: {kind: api_key, base_url: 'https://example.invalid/v1', secret: nv-key}
  nv-claude-safe: {driver: claude, auth: {kind: bridge, connection: nv-safe}}
aliases:
  glm: {connection: nv-claude, model: glm-5.4}
  glm-ro: {connection: nv-claude-safe, model: glm-5.4}
  boss: {connection: nv-claude-safe, model: glm-5.4, delegates: [glm-ro]}
  glm-full: {connection: nv-claude, model: glm-5.4, surface: full, cwd: /tmp}
";

/// 起動時に受け取った (トークン, ツール, モデル)。
type Launch = (Option<String>, Option<Vec<String>>, String);

/// 受け取った turn を記録し、合図があるまで終わらない。
struct Recorder {
    seen: Mutex<Vec<Launch>>,
    disallowed: Mutex<Vec<Vec<String>>>,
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
        self.disallowed
            .lock()
            .unwrap()
            .push(req.claude_disallowed_tools.clone());
        let release = self.release.clone();
        Ok(Box::pin(async_stream::stream! {
                    yield TurnEvent::TextDelta { text: "hi".into(), block: None };
                    yield TurnEvent::Usage {
                        prompt_tokens: 1, completion_tokens: 1, cache_read_tokens: 0,
                        input_includes_cache: false, cache_read_unknown: false, cache_write_tokens: 0,
                        cost_usd: None, context_tokens: Some(2), context_window: None,
         generation_ms: None,
         generation_tokens: None,
         rate_source: None,
        };
                    release.notified().await;
                    yield TurnEvent::Done { runtime_session_id: None, finish_reason: "stop".into() };
                }))
    }
}

fn state(bound: bool) -> (Arc<AppState>, Arc<Recorder>, Router) {
    let driver = Arc::new(Recorder {
        seen: Mutex::default(),
        disallowed: Mutex::default(),
        release: Arc::new(Notify::new()),
    });
    let drivers: HashMap<String, Arc<dyn AgentDriver>> = HashMap::from([
        ("nv-claude".into(), driver.clone() as Arc<dyn AgentDriver>),
        (
            "nv-claude-safe".into(),
            driver.clone() as Arc<dyn AgentDriver>,
        ),
    ]);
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
        // 既定の alias は learning 対象の接続で制限される (gated) ため、コマンド実行は拒否され Bash は出ない。
        Some(&["Read", "Edit", "Write", "Glob", "Grep"].map(String::from)[..])
    );
    assert_eq!(seen.2, "glm-5.4");
}

/// データポリシーで制限されない接続の読み取り専用 alias は、読み取りのコマンドのために Bash を残す。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_only_alias_on_a_no_training_connection_keeps_bash() {
    let (_state, driver, app) = state(true);
    let body =
        json!({"model": "glm-ro", "stream": true, "messages": [{"role": "user", "content": "hi"}]});
    let mut request = chat(&[("x-kotoyose-detach", "1"), ("x-kotoyose-events", "1")]);
    *request.body_mut() = Body::from(body.to_string());
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let (_, tools, _) = wait_for_driver(&driver).await;
    assert_eq!(
        tools.as_deref(),
        Some(&["Read", "Edit", "Write", "Bash", "Glob", "Grep"].map(String::from)[..])
    );
    driver.release.notify_one();
}

/// 同意した turn は Bash を出さず、一覧にない道具は元のまま残る。同意がない (gated) turn も同じ。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn execute_denied_bridge_turns_do_not_offer_bash() {
    let cwd = "/tmp";
    for consent in [true, false] {
        let (_state, driver, app) = state(true);
        let mut body = json!({"model": "glm-full", "stream": true, "messages": [{"role": "user", "content": "hi"}]});
        if consent {
            body["cwd"] = json!(cwd);
            body["selection"] = json!({"allow_training_workspace": true});
        }
        let mut request = chat(&[("x-kotoyose-detach", "1"), ("x-kotoyose-events", "1")]);
        *request.body_mut() = Body::from(body.to_string());
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        if status != StatusCode::OK {
            panic!(
                "{status} {:?}",
                response.into_body().collect().await.unwrap().to_bytes()
            );
        }
        let (_, tools, _) = wait_for_driver(&driver).await;
        assert_eq!(
            tools.as_deref(),
            Some(&["Read", "Edit", "Write", "Glob", "Grep"].map(String::from)[..]),
            "consent={consent}"
        );
        assert_eq!(
            driver.disallowed.lock().unwrap()[0],
            vec!["Bash".to_string()]
        );
        driver.release.notify_one();
    }
}

/// 委譲の grant がある orchestrator turn では Claude Code の `Agent` を隠し、普通の turn では隠さない。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn orchestrator_turn_hides_the_agent_tool_and_plain_turn_does_not() {
    for (model, expected) in [("boss", vec!["Agent".to_string()]), ("glm-ro", vec![])] {
        let (_state, driver, app) = state(true);
        let body = json!({"model": model, "stream": true, "messages": [{"role": "user", "content": "hi"}]});
        let mut request = chat(&[("x-kotoyose-detach", "1"), ("x-kotoyose-events", "1")]);
        *request.body_mut() = Body::from(body.to_string());
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        wait_for_driver(&driver).await;
        assert_eq!(driver.disallowed.lock().unwrap()[0], expected, "{model}");
        driver.release.notify_one();
    }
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

// ---- Anthropic Messages の変換口 ----

type Rule = Arc<dyn Fn(&str) -> Reply + Send + Sync>;

/// 受けた (キーの値, 本文) と、その応答を決める関数。
#[derive(Clone)]
struct Upstream {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    rule: Rule,
}

#[derive(Clone)]
enum Reply {
    /// 200 の SSE (本文そのまま)。
    Sse(String),
    /// 200 の JSON。
    Json(Value),
    /// 失敗。(HTTP 番号, retry-after, 本文)
    Status(u16, Option<u64>, &'static str),
}

async fn upstream_handler(
    State(upstream): State<Upstream>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let key = headers["authorization"]
        .to_str()
        .unwrap()
        .trim_start_matches("Bearer ")
        .to_owned();
    let reply = (upstream.rule)(&key);
    upstream
        .calls
        .lock()
        .unwrap()
        .push((key, serde_json::from_str(&body).unwrap()));
    match reply {
        Reply::Sse(text) => ([("content-type", "text/event-stream")], text).into_response(),
        Reply::Json(value) => axum::Json(value).into_response(),
        Reply::Status(code, retry_after, text) => {
            let mut response = (StatusCode::from_u16(code).unwrap(), text).into_response();
            if let Some(seconds) = retry_after {
                response
                    .headers_mut()
                    .insert("retry-after", seconds.to_string().parse().unwrap());
            }
            response
        }
    }
}

struct Bridge {
    state: Arc<AppState>,
    app: Router,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    token: String,
    _secrets: tempfile::TempDir,
}

const MODEL_REF: &str = "nvidia/glm-5.4";

fn text_sse(text: &str) -> Reply {
    Reply::Sse(format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"delta":{"content":text}}]}),
        json!({"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2}}),
    ))
}

/// `keys` が空なら 1 本のキー (`secret: solo`)、あれば a, b のように名前付きの複数キー。
async fn bridge(keys: &[&str], rule: impl Fn(&str) -> Reply + Send + Sync + 'static) -> Bridge {
    let upstream = Upstream {
        calls: Arc::default(),
        rule: Arc::new(rule),
    };
    let calls = upstream.calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route("/v1/chat/completions", post(upstream_handler))
                .layer(axum::extract::DefaultBodyLimit::disable())
                .with_state(upstream),
        )
        .await
        .unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let store = SecretStore::new(dir.path().join("secrets.json"), [7; 32]);
    store.set("solo", "sk-solo", None).unwrap();
    let entries: Vec<ApiKeyEntry> = keys
        .iter()
        .map(|name| {
            store
                .set(&format!("k-{name}"), &format!("sk-{name}"), None)
                .unwrap();
            ApiKeyEntry {
                name: (*name).into(),
                secret: Some(format!("k-{name}")),
                env: None,
            }
        })
        .collect();
    let mut config = ConfigV2::default();
    config.connections.insert(
        "nv".into(),
        Connection {
            driver: Driver::Openai,
            auth: AuthConfig::ApiKey {
                secret: keys.is_empty().then(|| "solo".to_owned()),
                env: None,
                base_url: Some(base),
                keys: (!keys.is_empty()).then_some(entries),
            },
            on: Placement::Local,
            provider: Some("nvidia".into()),
            data_policy: DataPolicy::TrainingAllowed,
            show_quota: false,
            artifacts: false,
            env: Default::default(),
        },
    );
    let state = AppState::new(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        Some(store),
    );
    let token = state.issue_bridge_token_for_test("nv", "glm-5.4");
    let app = build_router(state.clone());
    Bridge {
        state,
        app,
        calls,
        token,
        _secrets: dir,
    }
}

const MESSAGES: &str = "/v1/bridge/anthropic/v1/messages";

fn local() -> Option<SocketAddr> {
    Some(SocketAddr::from(([127, 0, 0, 1], 5555)))
}

fn call(
    uri: &str,
    token: Option<&str>,
    body: Vec<u8>,
    headers: &[(&str, &str)],
    peer: Option<SocketAddr>,
) -> Request<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let mut request = request.body(Body::from(body)).unwrap();
    if let Some(peer) = peer {
        request.extensions_mut().insert(ConnectInfo(peer));
    }
    request
}

fn anthropic_body(stream: bool) -> Vec<u8> {
    json!({
        "model": "claude-sonnet", "max_tokens": 64, "stream": stream,
        "system": "be brief",
        "messages": [{"role": "user", "content": "hi"}],
    })
    .to_string()
    .into_bytes()
}

async fn send(b: &Bridge, request: Request<Body>) -> (StatusCode, HeaderMap, String) {
    let response = b.app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = String::from_utf8(body.collect().await.unwrap().to_bytes().to_vec()).unwrap();
    (parts.status, parts.headers, body)
}

async fn post_messages(b: &Bridge, stream: bool) -> (StatusCode, HeaderMap, String) {
    let request = call(
        MESSAGES,
        Some(&b.token),
        anthropic_body(stream),
        &[],
        local(),
    );
    send(b, request).await
}

/// SSE の本文を (イベント名, data) の列にする。
fn events(body: &str) -> Vec<(String, Value)> {
    body.split("\n\n")
        .filter(|block| !block.trim().is_empty())
        .map(|block| {
            let mut name = String::new();
            let mut data = Value::Null;
            for line in block.lines() {
                if let Some(rest) = line.strip_prefix("event: ") {
                    name = rest.into();
                } else if let Some(rest) = line.strip_prefix("data: ") {
                    data = serde_json::from_str(rest).unwrap();
                }
            }
            (name, data)
        })
        .collect()
}

fn error_of(body: &str) -> (String, String) {
    let value: Value = serde_json::from_str(body).unwrap();
    (
        value["error"]["type"].as_str().unwrap().to_owned(),
        value["error"]["message"].as_str().unwrap().to_owned(),
    )
}

fn calls_to(b: &Bridge) -> usize {
    b.calls.lock().unwrap().len()
}

#[tokio::test]
async fn streams_text_and_tool_calls_end_to_end() {
    let chunks = [
        json!({"choices":[{"delta":{"reasoning_content":"think"}}]}),
        json!({"choices":[{"delta":{"content":"hello"}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"Read","arguments":"{\"path\":"}}]}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.txt\"}"}}]}}]}),
        json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":5,"completion_tokens":4}}),
    ];
    let mut sse: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    sse.push_str("data: [DONE]\n\n");
    let b = bridge(&[], move |_| Reply::Sse(sse.clone())).await;
    let (status, headers, body) = post_messages(&b, true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let events = events(&body);
    assert_eq!(events.first().unwrap().0, "message_start");
    assert_eq!(events.last().unwrap().0, "message_stop");
    let tool_args: String = events
        .iter()
        .filter(|(_, data)| data["delta"]["type"] == "input_json_delta")
        .map(|(_, data)| data["delta"]["partial_json"].as_str().unwrap())
        .collect();
    assert_eq!(tool_args, "{\"path\":\"a.txt\"}");
    assert!(
        events
            .iter()
            .any(|(_, d)| d["content_block"]["type"] == "tool_use")
    );
    let calls = b.calls.lock().unwrap();
    assert_eq!(calls[0].1["model"], "glm-5.4");
    assert_eq!(calls[0].1["messages"][0]["role"], "system");
    assert_eq!(calls[0].0, "sk-solo");
}

#[tokio::test]
async fn non_stream_returns_one_message() {
    let b = bridge(&[], |_| {
        Reply::Json(json!({
            "choices":[{"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":3,"completion_tokens":2}
        }))
    })
    .await;
    let (status, _, body) = post_messages(&b, false).await;
    assert_eq!(status, StatusCode::OK);
    let message: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(message["type"], "message");
    assert_eq!(message["stop_reason"], "end_turn");
    assert_eq!(message["content"][0]["text"], "hello");
    assert_eq!(b.calls.lock().unwrap()[0].1["stream"], false);
}

#[tokio::test]
async fn rate_limited_key_rotates_and_is_shared() {
    let b = bridge(&["a", "b"], |key| match key {
        "sk-a" => Reply::Status(429, Some(30), ""),
        _ => text_sse("ok"),
    })
    .await;
    let (status, _, body) = post_messages(&b, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(events(&body).last().unwrap().0, "message_stop");
    let key = kotoyose_domain::resolve::key_cooldown_key(MODEL_REF, "nv", Some("a"));
    let states = b.state.pool_state.read().await;
    assert!(states.get(&key).unwrap().cooldown_until.is_some());
}

#[tokio::test]
async fn single_key_cooldown_uses_the_plain_key() {
    let b = bridge(&[], |_| Reply::Status(429, None, "")).await;
    let (status, _, body) = post_messages(&b, true).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error_of(&body).0, "rate_limit_error");
    let key = kotoyose_domain::resolve::key_cooldown_key(MODEL_REF, "nv", None);
    let states = b.state.pool_state.read().await;
    assert!(states.get(&key).unwrap().cooldown_until.is_some());
}

#[tokio::test]
async fn all_keys_resting_returns_rate_limit_error() {
    let b = bridge(&["a", "b"], |_| Reply::Status(429, Some(30), "")).await;
    let (status, headers, body) = post_messages(&b, true).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error_of(&body).0, "rate_limit_error");
    let seconds: u64 = headers["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=30).contains(&seconds), "{seconds}");
    assert_eq!(calls_to(&b), 2);
}

#[tokio::test]
async fn all_keys_rejected_returns_authentication_error() {
    let b = bridge(&["a", "b"], |_| Reply::Status(401, None, "")).await;
    let (status, _, body) = post_messages(&b, true).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(error_of(&body).0, "authentication_error");
    assert_eq!(calls_to(&b), 2);
}

#[tokio::test]
async fn gone_model_is_marked_and_returns_not_found() {
    let b = bridge(&[], |_| Reply::Status(410, None, "")).await;
    let (status, _, body) = post_messages(&b, true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error_of(&body).0, "not_found_error");
    assert!(
        b.state
            .config
            .read()
            .await
            .unavailable_models
            .contains_key(MODEL_REF)
    );
}

#[tokio::test]
async fn rejects_bad_callers_without_calling_upstream() {
    let b = bridge(&[], |_| text_sse("ok")).await;
    let revoked = b.state.issue_bridge_token_for_test("nv", "glm-5.4");
    b.state.revoke_bridge_token_for_test(&revoked);
    let token = b.token.clone();
    let cases: Vec<(&str, Request<Body>, StatusCode)> = vec![
        (
            "no token",
            call(MESSAGES, None, anthropic_body(true), &[], local()),
            StatusCode::UNAUTHORIZED,
        ),
        (
            "revoked",
            call(MESSAGES, Some(&revoked), anthropic_body(true), &[], local()),
            StatusCode::UNAUTHORIZED,
        ),
        (
            "api key",
            call(
                MESSAGES,
                Some("kys_abc"),
                anthropic_body(true),
                &[],
                local(),
            ),
            StatusCode::UNAUTHORIZED,
        ),
        (
            "x-forwarded-for",
            call(
                MESSAGES,
                Some(&token),
                anthropic_body(true),
                &[("x-forwarded-for", "1.2.3.4")],
                local(),
            ),
            StatusCode::FORBIDDEN,
        ),
        (
            "x-real-ip",
            call(
                MESSAGES,
                Some(&token),
                anthropic_body(true),
                &[("x-real-ip", "1.2.3.4")],
                local(),
            ),
            StatusCode::FORBIDDEN,
        ),
        (
            "remote peer",
            call(
                MESSAGES,
                Some(&token),
                anthropic_body(true),
                &[],
                Some(SocketAddr::from(([10, 0, 0, 5], 5555))),
            ),
            StatusCode::FORBIDDEN,
        ),
        (
            "no connect info",
            call(MESSAGES, Some(&token), anthropic_body(true), &[], None),
            StatusCode::FORBIDDEN,
        ),
    ];
    for (label, request, expected) in cases {
        let (status, _, body) = send(&b, request).await;
        assert_eq!(status, expected, "{label}: {body}");
        assert_eq!(calls_to(&b), 0, "{label}");
    }
    // IPv4 射影のループバックは通る。
    let mapped = SocketAddr::from((
        std::net::Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x7f00, 1),
        5555,
    ));
    let request = call(
        MESSAGES,
        Some(&token),
        anthropic_body(true),
        &[],
        Some(mapped),
    );
    assert_eq!(send(&b, request).await.0, StatusCode::OK);
    // x-api-key でも通る。
    let request = call(
        MESSAGES,
        None,
        anthropic_body(true),
        &[("x-api-key", token.as_str())],
        local(),
    );
    assert_eq!(send(&b, request).await.0, StatusCode::OK);
}

#[tokio::test]
async fn context_overflow_maps_to_prompt_too_long() {
    let b = bridge(&[], |_| {
        Reply::Status(
            400,
            None,
            r#"{"error":{"message":"maximum context length is 8192 tokens"}}"#,
        )
    })
    .await;
    let (status, _, body) = post_messages(&b, true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (kind, message) = error_of(&body);
    assert_eq!(kind, "invalid_request_error");
    assert!(message.starts_with("prompt is too long"), "{message}");
}

#[tokio::test]
async fn large_body_is_accepted_up_to_the_limit() {
    let b = bridge(&[], |_| {
        Reply::Json(json!({
            "choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]
        }))
    })
    .await;
    let big = json!({
        "model": "m", "max_tokens": 8, "stream": false,
        "messages": [{"role": "user", "content": "x".repeat(3 * 1024 * 1024)}],
    })
    .to_string()
    .into_bytes();
    let (status, _, body) = send(&b, call(MESSAGES, Some(&b.token), big, &[], local())).await;
    assert_eq!(status, StatusCode::OK, "{}", &body[..body.len().min(200)]);
    let over = vec![b' '; 32 * 1024 * 1024 + 1];
    let (status, _, body) = send(&b, call(MESSAGES, Some(&b.token), over, &[], local())).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(error_of(&body).0, "request_too_large");
}

#[tokio::test]
async fn count_tokens_estimates() {
    let b = bridge(&[], |_| text_sse("ok")).await;
    let uri = format!("{MESSAGES}/count_tokens");
    let (status, _, body) = send(
        &b,
        call(&uri, Some(&b.token), anthropic_body(false), &[], local()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_str(&body).unwrap();
    assert!(value["input_tokens"].as_u64().unwrap() > 0);
    assert_eq!(calls_to(&b), 0);
}

#[tokio::test]
async fn query_string_is_ignored() {
    let b = bridge(&[], |_| text_sse("ok")).await;
    let uri = format!("{MESSAGES}?beta=true");
    let (status, _, _) = send(
        &b,
        call(&uri, Some(&b.token), anthropic_body(true), &[], local()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn ok_status_with_error_body_is_an_api_error() {
    let b = bridge(&[], |_| {
        Reply::Json(json!({"error": {"message": "quota exceeded for sk-solo"}}))
    })
    .await;
    let (status, _, body) = post_messages(&b, false).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let (kind, message) = error_of(&body);
    assert_eq!(kind, "api_error");
    assert!(message.contains("quota exceeded"), "{message}");
    assert!(!message.contains("sk-solo"), "{message}");
}

#[tokio::test]
async fn ok_status_without_choices_is_an_api_error() {
    let b = bridge(&[], |_| Reply::Json(json!({"choices": []}))).await;
    let (status, _, body) = post_messages(&b, false).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let (kind, message) = error_of(&body);
    assert_eq!(kind, "api_error");
    assert_eq!(message, "upstream returned no choices");
}

#[tokio::test]
async fn bearer_of_another_kind_does_not_shadow_the_api_key_header() {
    let b = bridge(&[], |_| text_sse("ok")).await;
    let request = call(
        MESSAGES,
        Some("kys_other"),
        anthropic_body(true),
        &[("x-api-key", b.token.as_str())],
        local(),
    );
    assert_eq!(send(&b, request).await.0, StatusCode::OK);
}

#[tokio::test]
async fn success_clears_the_rejected_mark_of_the_key() {
    let first = std::sync::atomic::AtomicBool::new(true);
    let b = bridge(&["a", "b"], move |key| {
        if key == "sk-a" && first.swap(false, std::sync::atomic::Ordering::SeqCst) {
            Reply::Status(401, None, "")
        } else {
            text_sse("ok")
        }
    })
    .await;
    let status_of = |b: &Bridge| {
        let state = b.state.clone();
        async move { state.key_usage.read().await.get("nv#a").map(|u| u.status) }
    };
    // a が 401 で拒否され、b で通る。
    assert_eq!(post_messages(&b, true).await.0, StatusCode::OK);
    assert_eq!(
        status_of(&b).await,
        Some(kotoyose_server::KeyStatus::Rejected)
    );
    // a が通ったら拒否の印は消える。
    assert_eq!(post_messages(&b, true).await.0, StatusCode::OK);
    assert_eq!(status_of(&b).await, Some(kotoyose_server::KeyStatus::Ok));
}

#[tokio::test]
async fn exhausted_responses_stop_claude_code_retries() {
    // 429 で全部休み。
    let b = bridge(&["a", "b"], |_| Reply::Status(429, Some(30), "")).await;
    let (status, headers, body) = post_messages(&b, true).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(headers["x-should-retry"], "false");
    assert!(headers.contains_key("retry-after"));
    assert!(error_of(&body).1.contains("rate limited"), "{body}");
    // 401 で全部拒否。
    let b = bridge(&["a", "b"], |_| Reply::Status(401, None, "")).await;
    let (_, headers, _) = post_messages(&b, true).await;
    assert_eq!(headers["x-should-retry"], "false");
}

#[tokio::test]
async fn credits_exhaustion_says_payment_required() {
    let b = bridge(&["a", "b"], |_| Reply::Status(402, Some(30), "")).await;
    let (status, headers, body) = post_messages(&b, true).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(headers["x-should-retry"], "false");
    assert!(error_of(&body).1.contains("payment required"), "{body}");
    // 休みが残ったままの次の要求も同じ。
    let (_, _, body) = post_messages(&b, true).await;
    assert!(error_of(&body).1.contains("payment required"), "{body}");
}

#[tokio::test]
async fn retry_after_zero_still_rests_the_key() {
    let b = bridge(&[], |_| Reply::Status(429, Some(0), "")).await;
    let (status, _, body) = post_messages(&b, true).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(error_of(&body).0, "rate_limit_error");
}

#[tokio::test]
async fn token_kinds_do_not_cross_over() {
    let b = bridge(&[], |_| text_sse("ok")).await;
    // 委譲の kyd_ は変換口を通らない。
    let request = call(
        MESSAGES,
        Some("kyd_0123456789abcdef0123456789abcdef"),
        anthropic_body(true),
        &[],
        local(),
    );
    assert_eq!(send(&b, request).await.0, StatusCode::UNAUTHORIZED);
    // 生きている kyb_ は /v1 の chat と mcp には通らない。
    for uri in ["/v1/chat/completions", "/v1/mcp"] {
        let request = call(uri, Some(&b.token), b"{}".to_vec(), &[], local());
        assert_eq!(send(&b, request).await.0, StatusCode::UNAUTHORIZED, "{uri}");
    }
    assert_eq!(calls_to(&b), 0);
}
