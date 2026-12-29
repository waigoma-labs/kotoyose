//! 会話タイトルの自動生成の設定 API (`/admin/settings/title-generation`)。
use super::sources_common::*;
use axum::http::StatusCode;
use kotoyose_domain::ConfigV2;
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use std::sync::Arc;

const PATH: &str = "/admin/settings/title-generation";
const SECRET_MARKERS: [&str; 4] = [
    "SECRET-NAME-123",
    "ENV-VALUE-456",
    "SECRET-ENV-789",
    "secret-host.invalid",
];

const CONNECTIONS: &str = r#"version: 2
connections:
  cli-sub: {driver: claude, on: local, auth: {kind: subscription}}
  cli-sub-iso: {driver: claude, on: isolated, auth: {kind: subscription}}
  cli-sub-trains: {driver: claude, on: local, data_policy: training_allowed, auth: {kind: subscription}}
  cli-key:
    driver: claude
    on: local
    auth: {kind: api_key, secret: SECRET-NAME-123, env: SECRET-ENV-789, base_url: 'https://secret-host.invalid/v1'}
    env: {ANTHROPIC_MODEL: ENV-VALUE-456}
  api-key: {driver: openai, on: local, data_policy: unknown, auth: {kind: api_key, secret: SECRET-NAME-123, base_url: 'https://secret-host.invalid/v1'}}
  api-local: {driver: openai, on: local, auth: {kind: local_llm, base_url: 'http://localhost:9/v1'}}
  api-sub: {driver: openai, on: local, auth: {kind: subscription}}
  bridged: {driver: claude, on: local, auth: {kind: bridge, connection: api-local}}
  codex-sub: {driver: codex, on: local, auth: {kind: subscription}}
  acp-sub: {driver: acp, on: local, auth: {kind: subscription}}
"#;

fn state_with(yaml: &str) -> (Arc<AppState>, axum::Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yml");
    std::fs::write(&path, yaml).unwrap();
    let config: ConfigV2 = serde_yaml_ng::from_str(yaml).unwrap();
    config.validate().expect("fixture config");
    let state = AppState::new(
        config,
        Some(path),
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
    );
    (state.clone(), build_router(state), dir)
}

async fn put(app: &axum::Router, body: Value) -> (StatusCode, Value) {
    call(app, "PUT", PATH, Some(body), true).await
}

fn connection<'a>(body: &'a Value, name: &str) -> &'a Value {
    body["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no connection {name}: {body}"))
}

#[tokio::test]
async fn get_reports_the_defaults_connections_and_counters() {
    let (_state, app, _dir) = state_with(CONNECTIONS);
    let (status, body) = get_json(&app, PATH).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["max_per_hour"], 60);
    assert_eq!(body["candidates"], json!([]));
    assert_eq!(body["configured"], false);
    assert_eq!(
        body["bounds"],
        json!({"max_candidates": 3, "max_per_hour": {"min": 1, "max": 600}, "model_max_chars": 200})
    );
    assert_eq!(
        body["counters"],
        json!({
            "calls": 0, "successes": 0, "failures": {}, "last_error": null,
            "skipped": {}, "cooled": {}, "input_tokens": 0, "output_tokens": 0
        })
    );

    let listed = body["connections"].as_array().unwrap();
    assert_eq!(listed.len(), 10);
    let names: Vec<_> = listed.iter().map(|c| c["name"].as_str().unwrap()).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted, "stable order");

    assert_eq!(
        connection(&body, "cli-sub"),
        &json!({"name": "cli-sub", "driver": "claude", "data_policy": "no_training",
                "on": "local", "eligible": true, "reason": null})
    );
    assert_eq!(
        connection(&body, "api-key"),
        &json!({"name": "api-key", "driver": "openai", "data_policy": "unknown",
                "on": "local", "eligible": true, "reason": null})
    );
    for (name, reason) in [
        ("api-sub", "auth"),
        ("bridged", "bridge"),
        ("codex-sub", "driver"),
        ("acp-sub", "driver"),
    ] {
        let entry = connection(&body, name);
        assert_eq!(entry["eligible"], false, "{name}");
        assert_eq!(entry["reason"], reason, "{name}");
    }
    assert_eq!(connection(&body, "api-local")["eligible"], true);
    assert_eq!(connection(&body, "cli-key")["eligible"], true);

    // 隔離が要る claude の接続 (on: isolated・学習されうる) は、bwrap が無ければ "isolation" で外れる。
    let isolation_available = kotoyose_runtime::isolation::bwrap_available();
    for name in ["cli-sub-iso", "cli-sub-trains"] {
        let entry = connection(&body, name);
        assert_eq!(entry["eligible"], isolation_available, "{name}");
        assert_eq!(
            entry["reason"],
            if isolation_available {
                Value::Null
            } else {
                json!("isolation")
            },
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_child_connection_is_listed_as_ineligible() {
    let yaml = "version: 2\nconnections:\n  far: {driver: claude, on: 'child:laptop', auth: {kind: subscription}}\n";
    let (_state, app, _dir) = state_with(yaml);
    let (_, body) = get_json(&app, PATH).await;
    let entry = connection(&body, "far");
    assert_eq!(entry["on"], "child:laptop");
    assert_eq!(entry["eligible"], false);
    assert_eq!(entry["reason"], "child");
}

#[tokio::test]
async fn no_secret_value_appears_in_get_or_put() {
    let (_state, app, _dir) = state_with(CONNECTIONS);
    let (_, body) = get_json(&app, PATH).await;
    let text = body.to_string();
    for marker in SECRET_MARKERS {
        assert!(!text.contains(marker), "{marker} leaked in GET: {text}");
    }
    let (status, body) = put(
        &app,
        json!({"candidates": [{"connection": "cli-key", "model": "m"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let text = body.to_string();
    for marker in SECRET_MARKERS {
        assert!(!text.contains(marker), "{marker} leaked in PUT: {text}");
    }
    for key in ["secret", "env", "base_url", "auth", "keys"] {
        assert!(connection(&body, "cli-key").get(key).is_none(), "{key}");
    }
}

#[tokio::test]
async fn put_saves_to_the_config_file_and_reloads() {
    let (state, app, dir) = state_with(CONNECTIONS);
    let (status, body) = put(
        &app,
        json!({"enabled": false, "max_per_hour": 120, "candidates": [
            {"connection": "api-key", "model": "gpt-mini"},
            {"connection": "cli-sub", "model": "claude-haiku-4-5"}
        ]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ok");
    assert_eq!(body["enabled"], false);
    assert_eq!(body["max_per_hour"], 120);
    assert_eq!(body["configured"], true);
    assert_eq!(
        body["candidates"],
        json!([
            {"connection": "api-key", "model": "gpt-mini"},
            {"connection": "cli-sub", "model": "claude-haiku-4-5"}
        ])
    );

    let saved = state.config.read().await.title_generation().unwrap();
    assert!(!saved.enabled);
    assert_eq!(saved.max_per_hour, 120);
    assert_eq!(saved.candidates.len(), 2);

    // ファイルから読み直しても同じ。
    let text = std::fs::read_to_string(dir.path().join("config.yml")).unwrap();
    let reloaded: ConfigV2 = serde_yaml_ng::from_str(&text).unwrap();
    reloaded.validate().expect("saved config validates");
    assert_eq!(reloaded.title_generation().unwrap(), saved);

    let (_, again) = get_json(&app, PATH).await;
    assert_eq!(again["candidates"], body["candidates"]);
    assert_eq!(again["max_per_hour"], 120);
}

#[tokio::test]
async fn omitted_fields_keep_their_current_values() {
    let (_state, app, _dir) = state_with(CONNECTIONS);
    put(
        &app,
        json!({"max_per_hour": 7, "candidates": [{"connection": "api-local", "model": "m"}]}),
    )
    .await;
    let (status, body) = put(&app, json!({"enabled": false})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    assert_eq!(body["max_per_hour"], 7);
    assert_eq!(body["candidates"].as_array().unwrap().len(), 1);
    let (status, body) = put(&app, json!({"candidates": []})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["candidates"], json!([]));
    assert_eq!(body["max_per_hour"], 7);

    // effort も往復する。設定ファイルの候補には書かない (前の版が読めるように)。
    let with_effort =
        json!([{"connection": "cli-sub", "model": "claude-haiku-4-5", "effort": "low"}]);
    let (status, body) = put(&app, json!({"candidates": with_effort})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["candidates"], with_effort);
    assert_eq!(get_json(&app, PATH).await.1["candidates"], with_effort);
}

#[tokio::test]
async fn invalid_bodies_are_422_without_echoing_values_and_change_nothing() {
    let (state, app, dir) = state_with(CONNECTIONS);
    let before = std::fs::read_to_string(dir.path().join("config.yml")).unwrap();
    let candidate =
        |connection: &str, model: &str| json!({"connection": connection, "model": model});
    let cases = [
        // 形
        json!({"max_per_hour": 0}),
        json!({"max_per_hour": 601}),
        json!({"max_per_hour": -1}),
        json!({"max_per_hour": 1.5}),
        json!({"max_per_hour": "LEAK-VALUE"}),
        json!({"max_per_hour": 99_999_999_999_u64}),
        json!({"enabled": "LEAK-VALUE"}),
        json!({"candidates": "LEAK-VALUE"}),
        json!({"LEAK-VALUE": 1}),
        json!({"candidates": [{"connection": "api-key", "model": "m", "LEAK-VALUE": 1}]}),
        json!({"candidates": [{"connection": "api-key", "model": "m", "effort": "--LEAK-VALUE"}]}),
        json!("LEAK-VALUE"),
        json!([1, 2]),
        json!({"candidates": [
            candidate("api-key", "a"), candidate("api-key", "b"),
            candidate("api-key", "c"), candidate("api-key", "d")]}),
        json!({"candidates": [candidate("api-key", "")]}),
        json!({"candidates": [candidate("api-key", "has LEAK-VALUE space")]}),
        json!({"candidates": [candidate("api-key", &"x".repeat(201))]}),
        json!({"candidates": [candidate(" ", "m")]}),
        // 存在しない接続と、適格でない接続
        json!({"candidates": [candidate("LEAK-VALUE-missing", "m")]}),
        json!({"candidates": [candidate("bridged", "m")]}),
        json!({"candidates": [candidate("codex-sub", "m")]}),
        json!({"candidates": [candidate("acp-sub", "m")]}),
        json!({"candidates": [candidate("api-sub", "m")]}),
        json!({"candidates": [candidate("api-key", "m"), candidate("bridged", "m")]}),
    ];
    for body in cases {
        let (status, error) = put(&app, body.clone()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}: {error}");
        let detail = error["detail"].as_str().expect("detail");
        assert!(!detail.contains("LEAK-VALUE"), "{body}: {detail}");
        assert!(!detail.contains("api-key"), "{body}: {detail}");
        assert!(!detail.contains("bridged"), "{body}: {detail}");
    }
    assert_eq!(
        state.config.read().await.title_generation().unwrap(),
        Default::default()
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("config.yml")).unwrap(),
        before,
        "nothing was written"
    );
}

#[tokio::test]
async fn a_child_connection_cannot_be_a_candidate() {
    let yaml = "version: 2\nconnections:\n  far: {driver: claude, on: 'child:laptop', auth: {kind: subscription}}\n";
    let (_state, app, _dir) = state_with(yaml);
    let (status, error) = put(
        &app,
        json!({"candidates": [{"connection": "far", "model": "m"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{error}");
    assert!(error["detail"].as_str().unwrap().contains("child"));
}

#[tokio::test]
async fn put_needs_the_csrf_header() {
    let (state, app, _dir) = state_with(CONNECTIONS);
    let body = json!({"enabled": false});
    let (status, _) = call(&app, "PUT", PATH, Some(body), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        state
            .config
            .read()
            .await
            .title_generation()
            .unwrap()
            .enabled
    );
}
