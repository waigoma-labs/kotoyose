//! Host の管理 API から Child アプリの更新を頼む (`app-update-remote/1`)。
#![cfg(unix)]

use crate::child_mtls::{
    Socket, TestHost, identity, publish_update, record, recv, send as send_frame,
};
use axum::{body::Body, http::Request, http::StatusCode};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use kotoyose_server::build_router;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;

const FEATURE: &str = "app-update-remote/1";
type Identity = rcgen::CertifiedKey<rcgen::KeyPair>;

async fn api(
    host: &TestHost,
    method: &str,
    path: &str,
    body: Option<Value>,
    authenticated: bool,
    csrf: bool,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("http://localhost{path}"))
        .header("content-type", "application/json");
    if authenticated {
        request = request.header(
            "authorization",
            format!("Basic {}", STANDARD.encode("admin:test-secret")),
        );
    }
    if csrf {
        request = request
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1");
    }
    let body = Body::from(body.map(|body| body.to_string()).unwrap_or_default());
    let response = tower::ServiceExt::oneshot(
        build_router(host.state.clone()),
        request.body(body).unwrap(),
    )
    .await
    .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn post(host: &TestHost, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    api(host, "POST", path, body, true, true).await
}

fn named(identity: &Identity, name: &str) -> Value {
    let mut row = record(identity, false);
    row["name"] = json!(name);
    row
}

fn hello_payload(build: char, features: &[&str], allowed: bool) -> Value {
    json!({
        "protocol": 2,
        "version": "1.0.0",
        "build_id": build.to_string().repeat(40),
        "features": features,
        "app_update": {"allowed": allowed},
    })
}

/// hello して、公開があれば届く offer まで読む。
async fn connect(host: &TestHost, identity: &Identity, hello: Value) -> Socket {
    let mut ws = host.connect(Some(identity)).await;
    send_frame(&mut ws, 0, "hello", hello).await;
    let welcome = recv(&mut ws).await;
    assert_eq!(welcome.kind, "hello_ok");
    assert_eq!(welcome.payload["features"], json!([FEATURE]));
    assert_eq!(recv(&mut ws).await.kind, "app_update_offer");
    ws
}

/// ここまでに Host が何も送っていないことを確かめる (heartbeat の往復で順序を固定する)。
async fn nothing_sent(ws: &mut Socket) {
    send_frame(ws, 0, "heartbeat", json!({})).await;
    assert_eq!(recv(ws).await.kind, "heartbeat");
    assert!(
        timeout(Duration::from_millis(100), ws.next())
            .await
            .is_err()
    );
}

/// Child が送った frame を Host が読み終えるまで待つ。
async fn processed(ws: &mut Socket) {
    send_frame(ws, 0, "heartbeat", json!({})).await;
    assert_eq!(recv(ws).await.kind, "heartbeat");
}

async fn update_of(host: &TestHost, name: &str) -> Value {
    let (status, body) = api(host, "GET", "/admin/children", None, true, false).await;
    assert_eq!(status, StatusCode::OK);
    body["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|child| child["name"] == name)
        .unwrap()["update"]
        .clone()
}

#[tokio::test]
async fn update_requests_need_the_admin_and_the_csrf_header() {
    let child = identity();
    let host = TestHost::start(Some(json!({"children":[named(&child, "win")],"codes":[]}))).await;
    publish_update(&host, "2.0.0", &"b".repeat(40), b"installer");
    let mut ws = connect(
        &host,
        &child,
        hello_payload('a', &["app-update/1", FEATURE], true),
    )
    .await;
    for path in ["/admin/children/win/update", "/admin/child-updates/apply"] {
        let (status, _) = api(&host, "POST", path, None, false, true).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        let (status, _) = api(&host, "POST", path, None, true, false).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    let (status, _) = post(&host, "/admin/children/unknown/update", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    nothing_sent(&mut ws).await;
    host.finish().await;
}

#[tokio::test]
async fn old_and_unpermitted_children_get_no_request() {
    let (old, closed, away) = (identity(), identity(), identity());
    let host = TestHost::start(Some(json!({"children":[
        named(&old, "old"), named(&closed, "closed"), named(&away, "away")
    ],"codes":[]})))
    .await;
    publish_update(&host, "2.0.0", &"b".repeat(40), b"installer");
    let mut old_ws = connect(&host, &old, hello_payload('a', &["app-update/1"], true)).await;
    let mut closed_ws = connect(
        &host,
        &closed,
        hello_payload('a', &["app-update/1", FEATURE], false),
    )
    .await;

    let (status, body) = post(&host, "/admin/child-updates/apply", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["requested"], json!([]));
    assert_eq!(
        body["skipped"],
        json!([
            {"name":"away","reason":"offline"},
            {"name":"closed","reason":"not_allowed"},
            {"name":"old","reason":"app_too_old"},
        ])
    );
    let (status, body) = post(&host, "/admin/children/closed/update", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["reason"], "not_allowed");
    nothing_sent(&mut old_ws).await;
    nothing_sent(&mut closed_ws).await;

    // Host の要求の本文で、許可は変わらない。
    let (status, _) = post(
        &host,
        "/admin/children/closed/update",
        Some(json!({"allowed":true,"host_app_update":true})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(update_of(&host, "closed").await["allowed"], false);
    nothing_sent(&mut closed_ws).await;
    host.finish().await;
}

#[tokio::test]
async fn the_request_carries_only_the_published_digest_and_success_is_the_new_build() {
    let child = identity();
    let other = identity();
    let host = TestHost::start(Some(json!({"children":[
        named(&child, "win"), named(&other, "other")
    ],"codes":[]})))
    .await;
    let offer = publish_update(&host, "2.0.0", &"b".repeat(40), b"installer");
    let features = ["app-update/1", FEATURE];
    let mut ws = connect(&host, &child, hello_payload('a', &features, true)).await;
    let mut other_ws = connect(&host, &other, hello_payload('a', &features, true)).await;

    let (status, body) = post(
        &host,
        "/admin/children/win/update",
        Some(json!({"sha256":"0".repeat(64),"url":"https://example.invalid","path":"/tmp/x","args":["x"],"interrupt":true})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["version"], "2.0.0");
    // Child が offer を捨てていても受けられるように、直前に送り直す。
    let resent = recv(&mut ws).await;
    assert_eq!(resent.kind, "app_update_offer");
    assert_eq!(resent.payload, offer);
    let request = recv(&mut ws).await;
    assert_eq!(request.stream, 0);
    assert_eq!(request.kind, "app_update_install");
    assert_eq!(request.payload, json!({"sha256": offer["sha256"]}));
    nothing_sent(&mut other_ws).await;

    // 別の Child が本文で名乗っても、認証した接続の分にしかならない。
    send_frame(
        &mut other_ws,
        0,
        "app_update_status",
        json!({"name":"win","allowed":true,"phase":"idle","error":"setup"}),
    )
    .await;
    send_frame(
        &mut other_ws,
        0,
        "app_update_refused",
        json!({"name":"win","reason":"not_allowed"}),
    )
    .await;
    processed(&mut other_ws).await;
    assert_eq!(update_of(&host, "win").await["phase"], "requested");

    send_frame(
        &mut ws,
        0,
        "app_update_status",
        json!({"allowed":true,"phase":"waiting","error":null,"received":9}),
    )
    .await;
    processed(&mut ws).await;
    assert_eq!(update_of(&host, "win").await["phase"], "waiting");
    let (status, body) = post(&host, "/admin/children/win/update", None).await;
    assert_eq!(
        (status, &body["reason"]),
        (StatusCode::CONFLICT, &json!("updating"))
    );

    send_frame(
        &mut ws,
        0,
        "app_update_status",
        json!({"allowed":true,"phase":"installing","received":9}),
    )
    .await;
    processed(&mut ws).await;
    drop(ws);
    let mut ws = host.connect(Some(&child)).await;
    send_frame(&mut ws, 0, "hello", hello_payload('b', &features, true)).await;
    assert_eq!(recv(&mut ws).await.kind, "hello_ok");
    processed(&mut ws).await;
    let done = update_of(&host, "win").await;
    assert_eq!(done["phase"], "updated");
    assert_eq!(done["eligibility"], "up_to_date");
    host.finish().await;
}
