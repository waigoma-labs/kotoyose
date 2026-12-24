//! 再起動の後の自動再開の on/off (`/admin/settings/resume-after-restart`)。
use super::sources_common::*;
use axum::http::StatusCode;
use kotoyose_domain::ConfigV2;
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use serde_json::json;

const PATH: &str = "/admin/settings/resume-after-restart";

#[tokio::test]
async fn is_on_by_default_then_persists_off_and_resets_with_null() {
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
        json!({"value": true, "configured": false, "default": true})
    );

    let (status, body) = call(&app, "PUT", PATH, Some(json!({"value": false})), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["value"], false);
    assert!(!state.config.read().await.resume_after_restart().unwrap());
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("resume_after_restart")
    );

    let (status, _) = call(&app, "PUT", PATH, Some(json!({"value": "no"})), true).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = call(&app, "PUT", PATH, Some(json!({"value": true})), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, body) = call(&app, "PUT", PATH, Some(json!({"value": null})), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["value"].clone(), body["configured"].clone()),
        (json!(true), json!(false))
    );
}
