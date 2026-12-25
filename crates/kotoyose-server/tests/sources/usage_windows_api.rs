//! 5 時間枠を先に始める設定の API (`/admin/settings/usage-windows`)。
use super::sources_common::*;
use axum::http::StatusCode;
use kotoyose_domain::ConfigV2;
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};

const PATH: &str = "/admin/settings/usage-windows";
const CONFIG: &str = r#"version: 2
connections:
  claude-sub: {driver: claude, on: local, auth: {kind: subscription}}
  codex-sub: {driver: codex, on: local, auth: {kind: subscription}}
  acp-sub: {driver: acp, on: local, auth: {kind: subscription}}
  local-llm: {driver: openai, on: local, auth: {kind: local_llm, base_url: 'http://localhost:9/v1'}}
"#;

fn app() -> (axum::Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yml");
    std::fs::write(&path, CONFIG).unwrap();
    let state = AppState::new(
        ConfigV2::from_yaml_str(CONFIG).unwrap(),
        Some(path),
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
    );
    (build_router(state), dir)
}

fn row<'a>(view: &'a Value, name: &str) -> &'a Value {
    view["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .unwrap()
}

#[tokio::test]
async fn subscriptions_are_listed_and_off_until_chosen() {
    let (app, dir) = app();
    let (status, view) = call(&app, "GET", PATH, None, false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["connections"].as_array().unwrap().len(), 3);
    assert_eq!(row(&view, "claude-sub")["setting"]["mode"], "off");
    assert_eq!(row(&view, "claude-sub")["reason"], Value::Null);
    assert_eq!(row(&view, "acp-sub")["reason"], "provider");

    let body = json!({"connections": {"codex-sub": {
        "mode": "scheduled", "model": "mini", "times": ["07:00"], "days": ["mon"]
    }}});
    let (status, _) = call(&app, "PUT", PATH, Some(body.clone()), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, view) = call(&app, "PUT", PATH, Some(body), true).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(row(&view, "codex-sub")["setting"]["times"][0], "07:00");

    // 接続を消したら設定も残さない。同じ名前で作り直した接続が、黙って送り始めないようにする。
    let (status, body) = call(&app, "DELETE", "/admin/connections/codex-sub", None, true).await;
    assert!(status.is_success(), "{body}");
    let saved = std::fs::read_to_string(dir.path().join("config.yml")).unwrap();
    assert!(!saved.contains("mini"), "{saved}");
}

#[tokio::test]
async fn unusable_settings_are_rejected_without_a_change() {
    let (app, dir) = app();
    for connections in [
        json!({"acp-sub": {"mode": "always", "model": "x"}}),
        json!({"local-llm": {"mode": "always", "model": "x"}}),
        json!({"missing": {"mode": "always", "model": "x"}}),
        json!({"claude-sub": {"mode": "always", "model": ""}}),
        json!({"claude-sub": {"mode": "scheduled", "model": "x"}}),
        json!({"claude-sub": {"mode": "scheduled", "model": "x", "times": ["25:00"]}}),
        json!({"claude-sub": {"mode": "sometimes", "model": "x"}}),
    ] {
        let body = json!({"connections": connections});
        let (status, answer) = call(&app, "PUT", PATH, Some(body.clone()), true).await;
        assert!(status.is_client_error(), "{body} -> {status} {answer}");
    }
    let saved = std::fs::read_to_string(dir.path().join("config.yml")).unwrap();
    assert_eq!(saved, CONFIG);
}

#[tokio::test]
async fn starting_needs_a_saved_model() {
    let (app, _dir) = app();
    let path = format!("{PATH}/claude-sub/start");
    let (status, _) = call(&app, "POST", &path, None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(&app, "POST", &path, None, true).await;
    assert_eq!(status, StatusCode::CONFLICT);
}
