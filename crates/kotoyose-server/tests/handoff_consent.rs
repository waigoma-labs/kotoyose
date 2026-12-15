//! 学習されうる接続への引き継ぎ: 同じ提供元の自動許可と、Console だけが付けられる承諾。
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
use std::{collections::HashMap, sync::Arc};
use tower::ServiceExt;

const YAML: &str = "
version: 2
connections:
  nv: {driver: openai, provider: nvidia, data_policy: training_allowed, auth: {kind: api_key, base_url: 'https://example.invalid/v1', env: PATH}}
  nv-claude: {driver: claude, auth: {kind: bridge, connection: nv}}
  nv-safe: {driver: claude, provider: nvidia, auth: {kind: subscription}}
  other: {driver: openai, provider: other, data_policy: training_allowed, auth: {kind: api_key, base_url: 'https://example.invalid/v1', env: PATH}}
places:
  host: {on: host}
pools:
  mix:
    candidates:
      - {model: nvidia/m1}
      - {model: other/m2}
models:
  nvidia/m1: {connections: [nv]}
  other/m2: {connections: [other]}
aliases:
  nemo: {connection: nv, model: nemo}
  glm: {connection: nv-claude, model: glm}
  safe: {connection: nv-safe, model: sonnet}
  foreign: {connection: other, model: x}
  lead: {compose: {model: mix, place: host}}
clients:
  caller: {aliases: ['*'], places: [local], max_surface: read}
";

struct Quiet;

#[async_trait]
impl AgentDriver for Quiet {
    async fn run_turn(&self, _req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        Ok(Box::pin(futures_util::stream::iter([
            TurnEvent::TextDelta {
                text: "hello".into(),
                block: None,
            },
            TurnEvent::Done {
                runtime_session_id: None,
                finish_reason: "stop".into(),
            },
        ])))
    }
}

fn setup() -> (Arc<AppState>, Router) {
    let drivers: HashMap<String, Arc<dyn AgentDriver>> = ["nv", "nv-claude", "nv-safe", "other"]
        .into_iter()
        .map(|name| (name.to_owned(), Arc::new(Quiet) as Arc<dyn AgentDriver>))
        .collect();
    let state = AppState::with_drivers(
        ConfigV2::from_yaml_str(YAML).expect("config"),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
        drivers,
    );
    state.set_self_url("127.0.0.1:8099".parse().unwrap());
    let app = build_router(state.clone());
    (state, app)
}

fn request(path: &str, body: Value, token: Option<&str>, key: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(format!("http://localhost{path}"))
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1")
        .header("content-type", "application/json");
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    if let Some(key) = key {
        builder = builder.header("x-conversation-key", key);
    }
    builder.body(Body::from(body.to_string())).expect("request")
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.clone().oneshot(request).await.expect("router");
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// `model` で会話 `key` の最初のターンを動かす。
async fn turn(app: &Router, key: &str, model: &str) {
    let body = json!({"model": model, "messages": [{"role": "user", "content": "first"}]});
    let (status, out) = send(
        app,
        request("/admin/chat/completions", body, None, Some(key)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
}

async fn preview(app: &Router, source: &str, target: &str, consent: bool) -> Value {
    let selection = consent.then(|| json!({"allow_training_handoff": true}));
    let body = json!({"source_conversation_key": source, "model": target, "message": "next", "selection": selection});
    send(
        app,
        request("/admin/sessions/handoff-preview", body, None, None),
    )
    .await
    .1
}

async fn handoff(
    app: &Router,
    key: &str,
    source: &str,
    target: &str,
    consent: bool,
) -> (StatusCode, Value) {
    let selection = consent.then(|| json!({"allow_training_handoff": true}));
    let body = json!({
        "model": target, "selection": selection, "handoff": {"source_session": source},
        "messages": [{"role": "user", "content": "next"}],
    });
    send(
        app,
        request("/admin/chat/completions", body, None, Some(key)),
    )
    .await
}

#[tokio::test]
async fn same_provider_training_turn_may_move_to_a_bridge_without_consent() {
    let (_state, app) = setup();
    turn(&app, "nemo-src", "nemo").await;
    let shown = preview(&app, "nemo-src", "glm", false).await;
    assert_eq!(shown["allowed"], true, "{shown}");
    let (status, out) = handoff(&app, "glm-1", "nemo-src", "glm", false).await;
    assert_eq!(status, StatusCode::OK, "{out}");
}

#[tokio::test]
async fn another_provider_or_a_no_training_run_is_blocked_and_consentable() {
    let (state, app) = setup();
    turn(&app, "nemo-src", "nemo").await;
    turn(&app, "safe-src", "safe").await;
    for (source, target) in [("nemo-src", "foreign"), ("safe-src", "glm")] {
        let shown = preview(&app, source, target, false).await;
        assert_eq!(shown["allowed"], false, "{source}->{target}: {shown}");
        assert_eq!(shown["policy_consentable"], true, "{shown}");
        let (status, _) = handoff(&app, &format!("k-{target}"), source, target, false).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // 承諾があれば preview も実際の引き継ぎも通り、使った turn に印が残る。
        let shown = preview(&app, source, target, true).await;
        assert_eq!(shown["allowed"], true, "{shown}");
        let key = format!("ok-{target}");
        let (status, out) = handoff(&app, &key, source, target, true).await;
        assert_eq!(status, StatusCode::OK, "{out}");
        let detail = state
            .sessions
            .get_session_detail(&key, None, None, Some("admin"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            detail.interactions[0].metadata["training_handoff_consent"],
            true
        );
    }
}

#[tokio::test]
async fn turns_record_the_connection_that_ran_them() {
    let (state, app) = setup();
    turn(&app, "glm-src", "glm").await;
    let detail = state
        .sessions
        .get_session_detail("glm-src", None, None, Some("admin"))
        .await
        .unwrap()
        .unwrap();
    let run = &detail.interactions[0].metadata["run_connection"];
    assert_eq!(run["connection"], "nv-claude");
    assert_eq!(run["provider"], "nvidia");
    assert_eq!(run["data_policy"], "training_allowed");
    assert!(
        detail.interactions[0]
            .metadata
            .get("training_handoff_consent")
            .is_none()
    );
}

#[tokio::test]
async fn a_row_without_a_recorded_connection_falls_back_to_origin() {
    let (state, app) = setup();
    // 古い記録 (接続の記録がない行) を直接作る。
    state
        .sessions
        .record_received(kotoyose_storage::InteractionRecord {
            conversation_key: Some("old-src".into()),
            api_key_name: Some("admin".into()),
            provider: Some("nvidia".into()),
            prompt: "old".into(),
            metadata: json!({}),
            ..Default::default()
        })
        .await
        .unwrap();
    let shown = preview(&app, "old-src", "glm", false).await;
    assert_eq!(shown["allowed"], false, "{shown}");
}

#[tokio::test]
async fn a_combo_target_needs_every_candidate() {
    let (_state, app) = setup();
    turn(&app, "nemo-src", "nemo").await;
    assert_eq!(
        preview(&app, "nemo-src", "lead", false).await["allowed"],
        false
    );
    assert_eq!(
        preview(&app, "nemo-src", "lead", true).await["allowed"],
        true
    );
}

#[tokio::test]
async fn v1_continue_ignores_the_consent() {
    let (state, app) = setup();
    let (_, token) = state.api_keys.create("key", Some("caller")).await.unwrap();
    turn(&app, "nemo-src", "nemo").await;
    // /v1 でも転送元を読めるよう、転送元は同じ所有者の key で作り直す。
    let mut first = request(
        "/v1/chat/completions",
        json!({"model":"nemo","messages":[{"role":"user","content":"first"}]}),
        Some(&token),
        Some("v1-src"),
    );
    first.headers_mut().remove("x-kotoyose-admin");
    assert_eq!(send(&app, first).await.0, StatusCode::OK);
    let body = json!({
        "source_conversation_key": "v1-src", "model": "foreign", "message": "next",
        "selection": {"allow_training_handoff": true},
    });
    let (status, out) = send(
        &app,
        request("/v1/sessions/continue", body, Some(&token), None),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
}

#[tokio::test]
async fn a_consented_handoff_keeps_working_on_later_turns_for_that_target_only() {
    let (_state, app) = setup();
    turn(&app, "other-src", "foreign").await;
    let (status, out) = handoff(&app, "conv", "other-src", "glm", true).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let next = |model: &str| {
        let body = json!({"model": model, "messages": [{"role": "user", "content": "again"}]});
        request("/admin/chat/completions", body, None, Some("conv"))
    };
    // 承諾した接続への次のターンは、承諾を付け直さなくても通る。
    assert_eq!(send(&app, next("glm")).await.0, StatusCode::OK);
    // 承諾していない接続 (別の学習されうる接続) へ切り替えたターンは断る。
    assert_eq!(send(&app, next("nemo")).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn consent_is_stored_only_for_connections_that_needed_it() {
    let (state, app) = setup();
    turn(&app, "nemo-src", "nemo").await;
    // no_training の渡す先は承諾なしで通るので、承諾を送っても何も残さない。
    let (status, out) = handoff(&app, "c-safe", "nemo-src", "safe", true).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let record = state
        .sessions
        .handoff("c-safe", "admin")
        .await
        .unwrap()
        .unwrap();
    assert!(record.training_consent.is_empty());
    // 承諾が要った接続だけを残す。
    turn(&app, "other-src", "foreign").await;
    let (status, out) = handoff(&app, "c-glm", "other-src", "glm", true).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let record = state
        .sessions
        .handoff("c-glm", "admin")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record.training_consent, vec!["nv-claude".to_owned()]);
}

#[tokio::test]
async fn v1_chat_ignores_the_handoff_and_its_consent() {
    let (state, app) = setup();
    let (_, token) = state.api_keys.create("key", Some("caller")).await.unwrap();
    turn(&app, "other-src", "foreign").await;
    let body = json!({
        "model": "glm", "selection": {"allow_training_handoff": true},
        "handoff": {"source_session": "other-src"},
        "messages": [{"role": "user", "content": "x"}],
    });
    let mut req = request("/v1/chat/completions", body, Some(&token), Some("v1-conv"));
    req.headers_mut().remove("x-kotoyose-admin");
    assert_eq!(send(&app, req).await.0, StatusCode::OK);
    // 引き継ぎは行われず、承諾の印も残らない。
    assert!(
        state
            .sessions
            .handoff("v1-conv", "key")
            .await
            .unwrap()
            .is_none()
    );
    let detail = state
        .sessions
        .get_session_detail("v1-conv", None, None, Some("key"))
        .await
        .unwrap()
        .unwrap();
    assert!(
        detail.interactions[0]
            .metadata
            .get("training_handoff_consent")
            .is_none()
    );
}
