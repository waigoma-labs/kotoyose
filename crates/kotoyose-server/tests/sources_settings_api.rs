//! GitHub 取得の既定トークン (`settings.sources_github_token`) の管理 API。
#[allow(dead_code, reason = "shared helpers; this binary uses only some")]
mod sources_common;

use axum::http::StatusCode;
use kotoyose_domain::ConfigV2;
use kotoyose_storage::SecretStore;
use serde_json::json;
use sources_common::*;

const PATH: &str = "/admin/settings/sources-github-token";

fn store_with(dir: &std::path::Path, names: &[&str]) -> SecretStore {
    let store = SecretStore::new(dir.join("secrets.json"), [7; 32]);
    for name in names {
        store.set(name, "tok-123456", None).unwrap();
    }
    store
}

#[tokio::test]
async fn unset_by_default() {
    let (_state, app) = app();
    let (status, body) = get_json(&app, PATH).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"secret": null, "missing": false}));
}

#[tokio::test]
async fn put_saves_reflects_in_get_and_null_clears() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = app_with(
        ConfigV2::default(),
        None,
        Some(store_with(dir.path(), &["gh"])),
    );
    let (status, body) = call(&app, "PUT", PATH, Some(json!({"secret": "gh"})), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"secret": "gh", "missing": false, "status": "ok"})
    );
    let (_, body) = get_json(&app, PATH).await;
    assert_eq!(body, json!({"secret": "gh", "missing": false}));
    assert_eq!(
        state
            .config
            .read()
            .await
            .sources_github_token_secret()
            .as_deref(),
        Some("gh")
    );

    let (status, body) = call(&app, "PUT", PATH, Some(json!({"secret": null})), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"secret": null, "missing": false, "status": "ok"})
    );
    assert_eq!(
        state.config.read().await.sources_github_token_secret(),
        None
    );
}

#[tokio::test]
async fn invalid_requests_are_rejected_and_leave_the_setting_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = app_with(
        ConfigV2::default(),
        None,
        Some(store_with(dir.path(), &["gh"])),
    );
    for body in [
        json!({"secret": "a/b"}),
        json!({"secret": "a..b"}),
        json!({"secret": ""}),
        json!({"secret": "absent"}),
        json!({"secret": 5}),
        json!({}),
    ] {
        let (status, error) = call(&app, "PUT", PATH, Some(body.clone()), true).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}: {error}");
    }
    let (_, error) = call(&app, "PUT", PATH, Some(json!({"secret": "absent"})), true).await;
    assert_eq!(error["detail"], "secret 'absent' not found");
    assert_eq!(
        state.config.read().await.sources_github_token_secret(),
        None
    );
    // 変更には CSRF ヘッダーが要る。
    let (status, _) = call(&app, "PUT", PATH, Some(json!({"secret": "gh"})), false).await;
    assert!(status.is_client_error(), "{status}");
    assert_eq!(
        state.config.read().await.sources_github_token_secret(),
        None
    );
}

#[tokio::test]
async fn put_without_a_secret_store_is_422() {
    let (_state, app) = app();
    let (status, _) = call(&app, "PUT", PATH, Some(json!({"secret": "gh"})), true).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn missing_is_true_when_the_named_secret_is_gone() {
    let mut config = ConfigV2::default();
    config
        .set_sources_github_token_secret(Some("deleted"))
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = app_with(config, None, Some(store_with(dir.path(), &["other"])));
    let (status, body) = get_json(&app, PATH).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"secret": "deleted", "missing": true}));
}
