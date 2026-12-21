//! 連続の自動起床の上限の全体の既定 (`/admin/settings/auto-wake`)。
use super::sources_common::*;
#[allow(dead_code, reason = "shared helpers; this binary uses only some")]
use axum::http::StatusCode;
use kotoyose_domain::ConfigV2;
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};

const PATH: &str = "/admin/settings/auto-wake";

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
    assert_eq!(
        body,
        json!({"value": 30, "configured": false, "default": 30, "bounds": {"min": 0, "max": 200}})
    );

    let (status, body) = put(&app, json!({"value": 80})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["value"].clone(), body["configured"].clone()),
        (json!(80), json!(true))
    );
    assert_eq!(
        state.config.read().await.auto_wake_default().unwrap(),
        Some(80)
    );
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("auto_wake_default")
    );

    // 0 は「起こさない」で有効な値。既定には戻らない。
    let (status, body) = put(&app, json!({"value": 0})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["value"].clone(), body["configured"].clone()),
        (json!(0), json!(true))
    );
    assert_eq!(
        get_json(&app, PATH).await.1["value"],
        json!(0),
        "0 must read back as 0"
    );

    let (status, body) = put(&app, json!({"value": null})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["value"].clone(), body["configured"].clone()),
        (json!(30), json!(false))
    );
    assert_eq!(state.config.read().await.auto_wake_default().unwrap(), None);
    assert!(
        !std::fs::read_to_string(&path)
            .unwrap()
            .contains("auto_wake_default")
    );
}

#[tokio::test]
async fn bounds_are_inclusive_and_out_of_range_is_400() {
    let (state, app) = app();
    for value in [0, 200] {
        let (status, body) = put(&app, json!({"value": value})).await;
        assert_eq!(status, StatusCode::OK, "{value}: {body}");
    }
    for value in [json!(201), json!(-1), json!(5_000_000_000_u64)] {
        let (status, error) = put(&app, json!({"value": value})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}: {error}");
        assert!(error["detail"].is_string(), "{error}");
    }
    // 拒否した保存は直前の値を変えない。
    assert_eq!(
        state.config.read().await.auto_wake_default().unwrap(),
        Some(200)
    );
}

#[tokio::test]
async fn non_integers_are_422_and_changes_need_csrf_and_login() {
    let (state, app) = app();
    for body in [
        json!({"value": 1.5}),
        json!({"value": "30"}),
        json!({"value": true}),
        json!({}),
    ] {
        let (status, error) = put(&app, body.clone()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}: {error}");
    }
    assert_eq!(state.config.read().await.auto_wake_default().unwrap(), None);
    let (status, _) = call(&app, "PUT", PATH, Some(json!({"value": 5})), false).await;
    assert!(status.is_client_error(), "{status}");
    assert_eq!(state.config.read().await.auto_wake_default().unwrap(), None);

    let (state, app) = app_requiring_login();
    for (method, body) in [("GET", None), ("PUT", Some(json!({"value": 5})))] {
        let (status, _) = call(&app, method, PATH, body, true).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method}");
    }
    assert_eq!(state.config.read().await.auto_wake_default().unwrap(), None);
}
