//! `GET /admin/places/{name}/file`: Host の Place 上の 1 ファイルを roots の内側だけ読む。
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http_body_util::BodyExt;
use kotoyose_domain::{ConfigV2, Isolation, Machine, Place};
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use serde_json::Value;
use std::path::Path;
use tower::ServiceExt;

const USER: &str = "kotoyose-service";
const PASS: &str = "test-token";

fn router(root: &Path) -> axum::Router {
    let mut config = ConfigV2::default();
    config.places.insert(
        "work".into(),
        Place {
            on: Machine::Host,
            isolation: Isolation::default(),
            cwd: None,
            roots: vec![root.display().to_string()],
            description: None,
        },
    );
    build_router(AppState::new(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new(USER, Some(PASS.into())),
        None,
    ))
}

async fn get(app: &axum::Router, place: &str, path: &str) -> (StatusCode, Value) {
    let query = if path.is_empty() {
        String::new()
    } else {
        format!("?path={}", urlencode(path))
    };
    let request = Request::builder()
        .uri(format!("http://localhost/admin/places/{place}/file{query}"))
        .header(
            "authorization",
            format!("Basic {}", STANDARD.encode(format!("{USER}:{PASS}"))),
        )
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn urlencode(raw: &str) -> String {
    raw.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn fixture() -> (tempfile::TempDir, std::path::PathBuf, axum::Router) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("root");
    std::fs::create_dir_all(root.join("dir")).unwrap();
    let app = router(&root);
    (tmp, root, app)
}

#[tokio::test]
async fn reads_a_text_file_inside_the_root() {
    let (_tmp, root, app) = fixture();
    std::fs::write(root.join("a.md"), "# 見出し\n").unwrap();
    let (status, body) = get(&app, "work", root.join("a.md").to_str().unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["content"], "# 見出し\n");
    assert_eq!(body["size"], 12);
    assert_eq!(body["truncated"], false);
    assert_eq!(body["binary"], false);
    assert_eq!(body["path"], root.join("a.md").to_str().unwrap());
}

#[tokio::test]
async fn rejects_bad_requests_with_the_documented_statuses() {
    let (tmp, root, app) = fixture();
    std::fs::write(tmp.path().join("outside.txt"), "x").unwrap();
    let outside = tmp.path().canonicalize().unwrap().join("outside.txt");
    for (path, status) in [
        ("", StatusCode::BAD_REQUEST),
        ("relative.txt", StatusCode::BAD_REQUEST),
        (outside.to_str().unwrap(), StatusCode::FORBIDDEN),
        (root.join("dir").to_str().unwrap(), StatusCode::NOT_FOUND),
        (
            root.join("none.txt").to_str().unwrap(),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (got, body) = get(&app, "work", path).await;
        assert_eq!(got, status, "{path}: {body}");
    }
    let (got, _) = get(&app, "missing", root.join("a").to_str().unwrap()).await;
    assert_eq!(got, StatusCode::UNPROCESSABLE_ENTITY);
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_pointing_outside_the_root_is_forbidden() {
    let (tmp, root, app) = fixture();
    std::fs::write(tmp.path().join("secret.txt"), "x").unwrap();
    let link = root.join("link.txt");
    std::os::unix::fs::symlink(tmp.path().join("secret.txt"), &link).unwrap();
    let (status, _) = get(&app, "work", link.to_str().unwrap()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn truncates_at_a_multibyte_boundary_and_flags_binary() {
    let (_tmp, root, app) = fixture();
    // 「あ」(3 バイト) を 1 MiB の境界をまたぐ数だけ並べる。349_526 文字 = 1_048_578 バイト。
    std::fs::write(root.join("big.txt"), "あ".repeat(349_526)).unwrap();
    let (status, body) = get(&app, "work", root.join("big.txt").to_str().unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["truncated"], true);
    assert_eq!(body["size"], 1_048_578);
    let content = body["content"].as_str().unwrap();
    assert_eq!(content.len(), 1_048_575);
    assert!(content.chars().all(|c| c == 'あ'));

    std::fs::write(root.join("bin.dat"), [0u8, 1, 2, 255]).unwrap();
    let (status, body) = get(&app, "work", root.join("bin.dat").to_str().unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["binary"], true);
    assert_eq!(body["content"], "");
    assert_eq!(body["size"], 4);
}

#[cfg(unix)]
#[tokio::test]
async fn a_fifo_is_not_found_and_does_not_hang() {
    let (_tmp, root, app) = fixture();
    let fifo = root.join("pipe");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let (status, _) = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        get(&app, "work", fifo.to_str().unwrap()),
    )
    .await
    .expect("the route must not block on a FIFO");
    assert_eq!(status, StatusCode::NOT_FOUND);
}
