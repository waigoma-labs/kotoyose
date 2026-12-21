use super::*;
use axum::{body::Body, http::Request, http::StatusCode};
use http_body_util::BodyExt;
use kotoyose_storage::{ApprovalDecision, StoragePool};
use tower::ServiceExt;

fn state() -> Arc<AppState> {
    let config: ConfigV2 = serde_yaml_ng::from_str(
        "version: 2\nconnections:\n  local: {driver: openai, on: local, auth: {kind: local_llm, base_url: 'http://localhost:9/v1'}}\n  codex: {driver: codex, on: local, auth: {kind: subscription}}\n",
    )
    .unwrap();
    AppState::new(
        config,
        None,
        StoragePool::memory(),
        crate::auth::AdminAuthConfig::new("admin", None),
        None,
    )
}

async fn call(
    state: &Arc<AppState>,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("http://localhost{uri}"))
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1")
        .header("content-type", "application/json");
    if method == "GET" {
        request = request.header("accept", "application/json");
    }
    let request = request
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .unwrap();
    let response = crate::build_router(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

const SETTINGS: &str = "/admin/settings/approval-judge";

#[tokio::test]
async fn get_reports_defaults_bounds_connections_and_counters() {
    let state = state();
    state.judge_counters.call();
    state.judge_counters.failure("format");
    let (status, body) = call(&state, "GET", SETTINGS, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], true);
    assert_eq!(body["max_per_hour"], 120);
    assert_eq!(body["active"], false, "候補が無ければ動かない");
    assert_eq!(body["configured"], false);
    assert_eq!(body["bounds"]["max_candidates"], 3);
    assert_eq!(body["counters"]["calls"], 1);
    assert_eq!(body["counters"]["failures"]["format"], 1);
    let connections = body["connections"].as_array().unwrap();
    let eligible = |name: &str| {
        connections
            .iter()
            .find(|c| c["name"] == name)
            .map(|c| c["eligible"].clone())
    };
    assert_eq!(eligible("local"), Some(json!(true)));
    assert_eq!(eligible("codex"), Some(json!(false)));
}

#[tokio::test]
async fn put_saves_applies_the_hourly_limit_and_keeps_omitted_fields() {
    let state = state();
    let now = std::time::Instant::now();
    assert_eq!(state.judge_limits.remaining_at(now), 120);
    let (status, body) = call(
        &state,
        "PUT",
        SETTINGS,
        Some(json!({"max_per_hour": 5, "candidates": [{"connection": "local", "model": "m"}]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["active"], true);
    assert_eq!(state.judge_limits.remaining_at(now), 5);
    // 省略した項目は今のまま。
    let (_, body) = call(&state, "PUT", SETTINGS, Some(json!({"enabled": false}))).await;
    assert_eq!(body["enabled"], false);
    assert_eq!(body["max_per_hour"], 5);
    assert_eq!(body["candidates"][0]["connection"], "local");
    assert_eq!(body["active"], false);
    let committed = state.config.read().await.approval_judge().unwrap();
    assert!(!committed.enabled && committed.candidates.len() == 1);
}

#[tokio::test]
async fn the_parent_window_defaults_to_ninety_seconds_is_saved_and_is_off_or_thirty_to_three_hundred()
 {
    let state = state();
    let (_, body) = call(&state, "GET", SETTINGS, None).await;
    assert_eq!(body["parent_window_seconds"], 90);
    assert_eq!(body["default"]["parent_window_seconds"], 90);
    assert_eq!(body["bounds"]["parent_window_seconds"]["min"], 30);
    assert_eq!(body["bounds"]["parent_window_seconds"]["max"], 300);
    let (status, body) = call(
        &state,
        "PUT",
        SETTINGS,
        Some(json!({"parent_window_seconds": 45})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["parent_window_seconds"], 45);
    // 0 は親の段を使わない。ほかの項目を送っても、窓は今のまま。
    let (_, body) = call(&state, "PUT", SETTINGS, Some(json!({"enabled": false}))).await;
    assert_eq!(body["parent_window_seconds"], 45);
    let (_, body) = call(
        &state,
        "PUT",
        SETTINGS,
        Some(json!({"parent_window_seconds": 0})),
    )
    .await;
    assert_eq!(body["parent_window_seconds"], 0);
    assert_eq!(
        state
            .config
            .read()
            .await
            .approval_judge()
            .unwrap()
            .parent_window_seconds,
        0
    );
    for bad in [
        json!({"parent_window_seconds": 1}),
        json!({"parent_window_seconds": 29}),
        json!({"parent_window_seconds": 301}),
        json!({"parent_window_seconds": -1}),
        json!({"parent_window_seconds": "60"}),
    ] {
        let (status, _) = call(&state, "PUT", SETTINGS, Some(bad.clone())).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    assert_eq!(
        state
            .config
            .read()
            .await
            .approval_judge()
            .unwrap()
            .parent_window_seconds,
        0
    );
}

#[tokio::test]
async fn put_refuses_bad_bodies_unknown_or_ineligible_connections_without_echoing_values() {
    let state = state();
    for body in [
        json!({"max_per_hour": 0}),
        json!({"max_per_hour": 1201}),
        json!({"unknown": "SECRET-VALUE"}),
        json!({"candidates": [{"connection": "missing", "model": "m"}]}),
        json!({"candidates": [{"connection": "codex", "model": "m"}]}),
        json!({"candidates": [{"connection": "local", "model": "a b"}]}),
        json!({"candidates": [{"connection": "local", "model": "m", "extra": "SECRET-VALUE"}]}),
        json!({"candidates": [
            {"connection": "local", "model": "1"}, {"connection": "local", "model": "2"},
            {"connection": "local", "model": "3"}, {"connection": "local", "model": "4"}]}),
    ] {
        let (status, answer) = call(&state, "PUT", SETTINGS, Some(body.clone())).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert!(!answer.to_string().contains("SECRET-VALUE"), "{answer}");
    }
    assert!(!state.config.read().await.settings.contains_key(JUDGE_KEY));
}

#[tokio::test]
async fn decisions_are_listed_newest_first_filtered_and_limited() {
    let state = state();
    for (child, parent, task) in [("c1", "p1", "t1"), ("c2", "p1", "t2"), ("c3", "p2", "t3")] {
        state
            .sessions
            .insert_approval_decision(&ApprovalDecision {
                id: 0,
                at: chrono::Utc::now(),
                conversation_key: child.into(),
                parent_conversation_key: Some(parent.into()),
                task_id: Some(task.into()),
                tool_title: "Bash: ls".into(),
                kind: "execute".into(),
                class: "execute".into(),
                stage: "judge".into(),
                decision: "allow".into(),
                judge_decision: None,
                reason: "ok".into(),
                connection: None,
                model: None,
                latency_ms: None,
            })
            .await
            .unwrap();
    }
    let ids = |body: &Value| -> Vec<String> {
        body["decisions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["conversation_key"].as_str().unwrap().to_owned())
            .collect()
    };
    let (status, all) = call(&state, "GET", "/admin/approval-decisions", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids(&all), ["c3", "c2", "c1"]);
    assert_eq!(all["retention"]["days"], 30);
    let (_, by_parent) = call(
        &state,
        "GET",
        "/admin/approval-decisions?conversation=p1",
        None,
    )
    .await;
    assert_eq!(ids(&by_parent), ["c2", "c1"]);
    let (_, by_task) = call(&state, "GET", "/admin/approval-decisions?task=t3", None).await;
    assert_eq!(ids(&by_task), ["c3"]);
    let (_, limited) = call(&state, "GET", "/admin/approval-decisions?limit=1", None).await;
    assert_eq!(ids(&limited), ["c3"]);
}

#[tokio::test]
async fn the_settings_and_the_list_need_an_admin() {
    let state = AppState::new(
        ConfigV2::default(),
        None,
        StoragePool::memory(),
        crate::auth::AdminAuthConfig::new("admin", Some("pw".into())),
        None,
    );
    for uri in [SETTINGS, "/admin/approval-decisions"] {
        let request = Request::builder()
            .uri(format!("http://localhost{uri}"))
            .header("accept", "application/json")
            .body(Body::empty())
            .unwrap();
        let response = crate::build_router(state.clone())
            .oneshot(request)
            .await
            .unwrap();
        assert!(
            matches!(
                response.status(),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::SEE_OTHER
            ),
            "{uri}: {}",
            response.status()
        );
    }
}

/// 起動時に、保存された設定の 1 時間あたりの上限で始まる (判断役が最初に呼ばれる前の設定の画面も、実際の枠と合う)。
#[tokio::test]
async fn the_hourly_limit_starts_from_the_saved_settings() {
    let config: ConfigV2 = serde_yaml_ng::from_str(
        "version: 2\nconnections:\n  local: {driver: openai, on: local, auth: {kind: local_llm, base_url: 'http://localhost:9/v1'}}\nsettings:\n  approval_judge:\n    max_per_hour: 7\n    candidates:\n      - {connection: local, model: m}\n",
    )
    .unwrap();
    let state = AppState::new(
        config,
        None,
        StoragePool::memory(),
        crate::auth::AdminAuthConfig::new("admin", None),
        None,
    );
    assert_eq!(
        state.judge_limits.remaining_at(std::time::Instant::now()),
        7
    );
}
