//! Host の Place が roots を `~/…` で書いても、Console はその内側のフォルダを Place として扱い、作成もできる。
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http_body_util::BodyExt;
use kotoyose_domain::{ConfigV2, Isolation, Machine, Place};
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use tower::ServiceExt;

const USER: &str = "kotoyose-service";
const PASS: &str = "test-token";

fn request(method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    let builder = Request::builder()
        .method(method)
        .uri(format!("http://localhost{uri}"))
        .header(
            "authorization",
            format!("Basic {}", STANDARD.encode(format!("{USER}:{PASS}"))),
        )
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1");
    match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string())),
        None => builder.body(Body::empty()),
    }
    .expect("request")
}

async fn send(app: &axum::Router, req: Request<Body>) -> (StatusCode, Value) {
    let response = app.clone().oneshot(req).await.expect("response");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn tilde_roots_are_expanded_for_the_catalog_and_folder_creation() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("ws")).unwrap();
    // この統合テストはこの 1 件だけなので、HOME の差し替えは他のテストと競合しない。
    unsafe { std::env::set_var("HOME", home.path()) };
    let mut config = ConfigV2::default();
    config.places.insert(
        "work".into(),
        Place {
            on: Machine::Host,
            isolation: Isolation::default(),
            cwd: Some("~/ws".into()),
            roots: vec!["~/ws".into()],
            description: None,
        },
    );
    let state = AppState::new(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new(USER, Some(PASS.into())),
        None,
    );
    let app = build_router(state);
    let ws = home.path().join("ws");

    let (status, catalog) = send(&app, request("GET", "/admin/components/catalog", None)).await;
    assert_eq!(status, StatusCode::OK);
    let place = &catalog["places"][0];
    assert_eq!(place["roots"][0], ws.display().to_string());
    assert_eq!(place["cwd"], ws.display().to_string());

    let target = ws.join("fresh");
    let (status, created) = send(
        &app,
        request(
            "POST",
            "/admin/places/work/folders",
            Some(json!({"path": target.display().to_string()})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert!(target.is_dir());

    let uri = format!("/admin/places/work/folders?path={}", ws.display());
    let (status, listed) = send(&app, request("GET", &uri, None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["directories"][0]["name"], "fresh");
}
