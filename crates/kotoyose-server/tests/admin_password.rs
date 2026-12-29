//! `/admin/password` (Console のパスワードを画面から決める) の管理 API。
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use http_body_util::BodyExt;
use kotoyose_domain::ConfigV2;
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use tower::ServiceExt;

const ENV: &str = "# Settings\r\nPORT=8001\r\n# KOTOYOSE_BASIC_USER=admin\r\n# KOTOYOSE_TOKEN=\r\n# HOST=0.0.0.0\r\n";

fn state(file: Option<&Path>, password: Option<&str>) -> Arc<AppState> {
    let mut state = AppState::new(
        ConfigV2::default(),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", password.map(str::to_owned)),
        None,
    );
    Arc::get_mut(&mut state).unwrap().settings_file = file.map(Path::to_owned);
    state
}

async fn send(
    state: &Arc<AppState>,
    method: &str,
    login: Option<&str>,
    csrf: bool,
    body: Value,
) -> (StatusCode, Value) {
    send_to(state, "/admin/password", method, login, csrf, body).await
}

async fn send_to(
    state: &Arc<AppState>,
    path: &str,
    method: &str,
    login: Option<&str>,
    csrf: bool,
    body: Value,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("http://localhost{path}"))
        .header("content-type", "application/json");
    if csrf {
        request = request
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1");
    }
    if let Some(password) = login {
        let encoded = STANDARD.encode(format!("admin:{password}"));
        request = request.header("authorization", format!("Basic {encoded}"));
    }
    let response = build_router(state.clone())
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn the_first_password_goes_into_the_settings_file_and_waits_for_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("host.env");
    std::fs::write(&file, ENV).unwrap();
    let state = state(Some(&file), None);

    let (status, view) = send(&state, "GET", None, false, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (
            &view["available"],
            &view["set"],
            &view["waiting"],
            &view["user"]
        ),
        (&json!(true), &json!(false), &json!(false), &json!("admin"))
    );

    let body = json!({"password": "correct \"horse\" #1"});
    let (status, _) = send(&state, "PUT", None, false, body.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "other sites cannot set it");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), ENV);

    let (status, view) = send(&state, "PUT", None, true, body).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["waiting"], true);
    assert!(!view.to_string().contains("horse"), "never sent back");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "# Settings\r\nPORT=8001\r\nKOTOYOSE_BASIC_USER=\"admin\"\r\nKOTOYOSE_TOKEN=\"correct \"horse\" #1\"\r\n# HOST=0.0.0.0\r\n"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn a_password_in_use_is_needed_to_change_it() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("host.env");
    std::fs::write(&file, "KOTOYOSE_TOKEN=old-password\n").unwrap();
    let state = state(Some(&file), Some("old-password"));

    let (status, _) = send(&state, "GET", None, false, Value::Null).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    for current in [json!({}), json!({"current": "wrong"})] {
        let mut body = current;
        body["password"] = json!("new-password");
        let (status, _) = send(&state, "PUT", Some("old-password"), true, body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let body = json!({"password": "new-password", "current": "old-password"});
    let (status, view) = send(&state, "PUT", Some("old-password"), true, body).await;
    assert_eq!((status, &view["waiting"]), (StatusCode::OK, &json!(true)));
    // 利用者名は、書いていなければ今のまま変えない。
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "KOTOYOSE_TOKEN=\"new-password\"\n"
    );
}

#[tokio::test]
async fn what_would_stop_the_host_from_starting_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("host.env");
    std::fs::write(&file, ENV).unwrap();
    let state = state(Some(&file), None);
    for password in ["short", "two\nlines-of-text", &"x".repeat(129)] {
        let (status, _) = send(&state, "PUT", None, true, json!({"password": password})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{password:?}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), ENV);

    std::fs::write(&file, "PORT=1\nnot a setting\n").unwrap();
    let body = json!({"password": "long-enough"});
    let (status, answer) = send(&state, "PUT", None, true, body).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        answer["detail"].as_str().unwrap().contains("Line 2"),
        "{answer}"
    );
}

#[tokio::test]
async fn a_host_without_a_settings_file_says_so() {
    let state = state(None, None);
    let (_, view) = send(&state, "GET", None, false, Value::Null).await;
    assert_eq!(view, json!({"available": false, "set": false}));
    let body = json!({"password": "long-enough"});
    let (status, _) = send(&state, "PUT", None, true, body).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn the_port_for_children_is_written_to_the_settings_file() {
    let path = "/admin/children/enrollment";
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("host.env");
    std::fs::write(&file, ENV).unwrap();
    let host = state(Some(&file), None);
    let (_, before) = send_to(&host, path, "GET", None, false, Value::Null).await;
    assert_eq!(
        (
            &before["can_enable"],
            &before["listening"],
            &before["waiting"]
        ),
        (&json!(true), &json!(false), &json!(false))
    );
    let refused = send_to(&host, path, "POST", None, false, json!({})).await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    let (status, answer) = send_to(&host, path, "POST", None, true, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(
        written.contains(&format!("KOTOYOSE_CHILD_PORT=\"{}\"", answer["port"])),
        "{written}"
    );
    assert!(written.starts_with(ENV), "the rest stays as it was");
    let (_, after) = send_to(&host, path, "GET", None, false, Value::Null).await;
    assert_eq!(after["waiting"], true);

    let without_file = state(None, None);
    let (_, view) = send_to(&without_file, path, "GET", None, false, Value::Null).await;
    assert_eq!(view["can_enable"], false);
    let (status, _) = send_to(&without_file, path, "POST", None, true, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
}
