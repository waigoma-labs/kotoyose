//! 実行時間の上限の設定 API (`/admin/settings/turn-timeout`)。
#[allow(dead_code, reason = "shared helpers; this binary uses only some")]
mod sources_common;

use axum::http::StatusCode;
use kotoyose_domain::ConfigV2;
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use sources_common::*;

const PATH: &str = "/admin/settings/turn-timeout";

async fn put(app: &axum::Router, body: Value) -> (StatusCode, Value) {
    call(app, "PUT", PATH, Some(body), true).await
}

#[tokio::test]
async fn reports_the_default_then_persists_changes_and_resets_with_null() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yml");
    std::fs::write(&path, "version: 2\n").unwrap();
    let state = AppState::new(
        ConfigV2::default(),
        Some(path.clone()),
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
    );
    let app = build_router(state.clone());
    let (status, body) = get_json(&app, PATH).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["seconds"], 3600);
    assert_eq!(body["configured"], false);
    assert_eq!(body["default"], 3600);
    assert_eq!(body["bounds"], json!({"min": 1, "max": 86_400}));

    let (status, body) = put(&app, json!({"seconds": 7200})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["seconds"].clone(), body["configured"].clone()),
        (json!(7200), json!(true))
    );
    assert_eq!(
        state.config.read().await.turn_timeout_seconds().unwrap(),
        Some(7200)
    );
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("turn_timeout_seconds")
    );

    let (status, body) = put(&app, json!({"seconds": null})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["seconds"].clone(), body["configured"].clone()),
        (json!(3600), json!(false))
    );
    assert_eq!(
        state.config.read().await.turn_timeout_seconds().unwrap(),
        None
    );
    assert!(
        !std::fs::read_to_string(&path)
            .unwrap()
            .contains("turn_timeout_seconds")
    );
}

#[tokio::test]
async fn invalid_values_are_rejected_with_422_and_changes_need_csrf() {
    let (state, app) = app();
    for body in [
        json!({"seconds": 0}),
        json!({"seconds": 86_401}),
        json!({"seconds": -5}),
        json!({"seconds": 1.5}),
        json!({"seconds": "60"}),
        json!({}),
    ] {
        let (status, error) = put(&app, body.clone()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}: {error}");
        assert!(error["detail"].is_string(), "{error}");
    }
    assert_eq!(
        state.config.read().await.turn_timeout_seconds().unwrap(),
        None
    );
    let (status, _) = call(&app, "PUT", PATH, Some(json!({"seconds": 60})), false).await;
    assert!(status.is_client_error(), "{status}");
}
