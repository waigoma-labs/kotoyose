//! `GET /admin/places/{name}/file/download`: Host の Place のファイルを、添付として roots の内側だけ渡す。
//! `.../file/image` は同じ境界で、画像だけを画面の中に出せる形で渡す。
use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http_body_util::BodyExt;
use kotoyose_domain::{ConfigV2, Isolation, Machine, Place};
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use serde_json::Value;
use std::path::{Path, PathBuf};
use tower::ServiceExt;

const USER: &str = "kotoyose-service";
const PASS: &str = "test-token";
const LIMIT: u64 = 2 * 1024 * 1024 * 1024;

fn router(root: &Path) -> axum::Router {
    let mut config = ConfigV2::default();
    for (name, on) in [
        ("work", Machine::Host),
        ("remote", Machine::Child("win".into())),
    ] {
        config.places.insert(
            name.into(),
            Place {
                on,
                isolation: Isolation::default(),
                cwd: None,
                roots: vec![root.display().to_string()],
                description: None,
            },
        );
    }
    build_router(AppState::new(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new(USER, Some(PASS.into())),
        None,
    ))
}

fn fixture() -> (tempfile::TempDir, PathBuf, axum::Router) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("root");
    std::fs::create_dir_all(root.join("dir")).unwrap();
    let app = router(&root);
    (tmp, root, app)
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

fn request(place: &str, path: &str) -> axum::http::request::Builder {
    request_to("download", place, path)
}

fn request_to(endpoint: &str, place: &str, path: &str) -> axum::http::request::Builder {
    Request::builder()
        .uri(format!(
            "http://localhost/admin/places/{place}/file/{endpoint}?path={}",
            urlencode(path)
        ))
        .header("host", "localhost")
        .header(
            "authorization",
            format!("Basic {}", STANDARD.encode(format!("{USER}:{PASS}"))),
        )
}

async fn send(app: &axum::Router, request: axum::http::request::Builder) -> Response<Body> {
    app.clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn download(app: &axum::Router, place: &str, path: &Path) -> Response<Body> {
    send(app, request(place, path.to_str().unwrap())).await
}

async fn bytes_of(response: Response<Body>) -> Vec<u8> {
    response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec()
}

async fn detail_of(response: Response<Body>) -> String {
    let body: Value = serde_json::from_slice(&bytes_of(response).await).unwrap_or(Value::Null);
    body["detail"].as_str().unwrap_or_default().to_owned()
}

fn header<'a>(response: &'a Response<Body>, name: &str) -> &'a str {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

#[tokio::test]
async fn sends_the_exact_bytes_as_an_attachment_that_cannot_run() {
    let (_tmp, root, app) = fixture();
    // 1 回の読み取りより大きく、HTML を含むバイナリ。
    let mut content = b"<script>alert(1)</script>\0".to_vec();
    content.extend((0..200_000u32).map(|n| n as u8));
    std::fs::write(root.join("page.html"), &content).unwrap();
    let response = download(&app, "work", &root.join("page.html")).await;
    assert_eq!(response.status(), StatusCode::OK);
    for (name, value) in [
        ("content-type", "application/octet-stream"),
        (
            "content-disposition",
            "attachment; filename*=UTF-8''page.html",
        ),
        ("x-content-type-options", "nosniff"),
        ("content-security-policy", "sandbox; default-src 'none'"),
        ("cache-control", "no-store"),
        ("accept-ranges", "none"),
    ] {
        assert_eq!(header(&response, name), value, "{name}");
    }
    assert_eq!(
        header(&response, "content-length"),
        content.len().to_string()
    );
    assert_eq!(bytes_of(response).await, content);
}

#[tokio::test]
async fn a_range_request_still_gets_the_whole_file() {
    let (_tmp, root, app) = fixture();
    std::fs::write(root.join("a.bin"), b"0123456789").unwrap();
    let response = send(
        &app,
        request("work", root.join("a.bin").to_str().unwrap()).header("range", "bytes=2-3"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(bytes_of(response).await, b"0123456789");
}

#[tokio::test]
async fn a_japanese_name_and_reserved_characters_are_percent_encoded() {
    let (_tmp, root, app) = fixture();
    let path = root.join("成果 物';%.zip");
    std::fs::write(&path, "x").unwrap();
    let response = download(&app, "work", &path).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header(&response, "content-disposition"),
        "attachment; filename*=UTF-8''%E6%88%90%E6%9E%9C%20%E7%89%A9%27%3B%25.zip"
    );
}

#[tokio::test]
async fn an_empty_file_is_downloaded_as_empty() {
    let (_tmp, root, app) = fixture();
    std::fs::write(root.join("empty"), "").unwrap();
    let response = download(&app, "work", &root.join("empty")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "content-length"), "0");
    assert!(bytes_of(response).await.is_empty());
}

#[tokio::test]
async fn refuses_paths_the_reader_refuses() {
    let (tmp, root, app) = fixture();
    std::fs::write(tmp.path().join("outside.txt"), "x").unwrap();
    let outside = tmp.path().canonicalize().unwrap().join("outside.txt");
    for (path, status) in [
        (String::new(), StatusCode::BAD_REQUEST),
        ("relative.txt".into(), StatusCode::BAD_REQUEST),
        (
            format!("{}/../outside.txt", root.display()),
            StatusCode::BAD_REQUEST,
        ),
        (outside.display().to_string(), StatusCode::FORBIDDEN),
        (
            root.join("dir").display().to_string(),
            StatusCode::NOT_FOUND,
        ),
        (
            root.join("none").display().to_string(),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let response = send(&app, request("work", &path)).await;
        assert_eq!(response.status(), status, "{path}");
        assert_eq!(header(&response, "content-disposition"), "", "{path}");
    }
    let response = download(&app, "missing", &outside).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_pointing_outside_the_root_is_forbidden() {
    let (tmp, root, app) = fixture();
    std::fs::write(tmp.path().join("secret.txt"), "x").unwrap();
    std::os::unix::fs::symlink(tmp.path().join("secret.txt"), root.join("link.txt")).unwrap();
    let response = download(&app, "work", &root.join("link.txt")).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_child_place_whose_child_is_offline_says_so() {
    let (_tmp, root, app) = fixture();
    std::fs::write(root.join("a"), "x").unwrap();
    let response = download(&app, "remote", &root.join("a")).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(detail_of(response).await, "Child 'win' is offline");
}

#[tokio::test]
async fn needs_an_admin_and_refuses_another_origin() {
    let (_tmp, root, app) = fixture();
    std::fs::write(root.join("a"), "x").unwrap();
    let path = root.join("a").display().to_string();
    let anonymous = Request::builder()
        .uri(format!(
            "http://localhost/admin/places/work/file/download?path={}",
            urlencode(&path)
        ))
        .header("host", "localhost");
    assert_eq!(
        send(&app, anonymous).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let foreign = request("work", &path).header("origin", "http://evil.example");
    assert_eq!(send(&app, foreign).await.status(), StatusCode::FORBIDDEN);
    let own = request("work", &path).header("origin", "http://localhost");
    assert_eq!(send(&app, own).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_size_limit_is_two_gib() {
    let (_tmp, root, app) = fixture();
    // 中身を書かないスパースファイル。本文は読まずに、ヘッダーだけを確かめる。
    for (name, size) in [("max", LIMIT), ("over", LIMIT + 1)] {
        std::fs::File::create(root.join(name))
            .unwrap()
            .set_len(size)
            .unwrap();
    }
    let response = download(&app, "work", &root.join("max")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "content-length"), LIMIT.to_string());
    let response = download(&app, "work", &root.join("over")).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn a_file_that_shrinks_ends_the_body_with_an_error() {
    let (_tmp, root, app) = fixture();
    std::fs::write(root.join("a.bin"), vec![1u8; 300_000]).unwrap();
    let response = download(&app, "work", &root.join("a.bin")).await;
    assert_eq!(header(&response, "content-length"), "300000");
    // 本文はまだ読まれていないので、ここで縮めると途中で終わりに当たる。
    std::fs::OpenOptions::new()
        .write(true)
        .open(root.join("a.bin"))
        .unwrap()
        .set_len(100_000)
        .unwrap();
    assert!(response.into_body().collect().await.is_err());
}

#[tokio::test]
async fn a_file_that_grows_is_cut_at_the_announced_size() {
    let (_tmp, root, app) = fixture();
    std::fs::write(root.join("a.log"), "start").unwrap();
    let response = download(&app, "work", &root.join("a.log")).await;
    std::fs::write(root.join("a.log"), "start and more").unwrap();
    assert_eq!(bytes_of(response).await, b"start");
}

async fn image(app: &axum::Router, path: &Path) -> Response<Body> {
    send(app, request_to("image", "work", path.to_str().unwrap())).await
}

#[tokio::test]
async fn an_image_is_shown_by_its_content_and_nothing_else_is() {
    let (tmp, root, app) = fixture();
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend((0..100_000u32).map(|n| n as u8));
    // 名前ではなく中身で決める。
    std::fs::write(root.join("shot.txt"), &png).unwrap();
    let response = image(&app, &root.join("shot.txt")).await;
    assert_eq!(response.status(), StatusCode::OK);
    for (name, value) in [
        ("content-type", "image/png"),
        ("content-disposition", "inline; filename*=UTF-8''shot.txt"),
        ("x-content-type-options", "nosniff"),
        ("content-security-policy", "sandbox; default-src 'none'"),
    ] {
        assert_eq!(header(&response, name), value, "{name}");
    }
    assert_eq!(
        bytes_of(response).await,
        png,
        "the first bytes are not lost"
    );

    for (name, content) in [
        ("fake.png", &b"<script>alert(1)</script>"[..]),
        ("drawing.svg", b"<svg xmlns='http://www.w3.org/2000/svg'/>"),
        ("empty.png", b""),
    ] {
        std::fs::write(root.join(name), content).unwrap();
        let response = image(&app, &root.join(name)).await;
        assert_eq!(
            response.status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{name}"
        );
    }

    let outside = tmp.path().canonicalize().unwrap().join("outside.png");
    std::fs::write(&outside, &png).unwrap();
    assert_eq!(image(&app, &outside).await.status(), StatusCode::FORBIDDEN);

    let big = std::fs::File::create(root.join("big.png")).unwrap();
    big.set_len(20 * 1024 * 1024 + 1).unwrap();
    let response = image(&app, &root.join("big.png")).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let foreign = request_to("image", "work", root.join("shot.txt").to_str().unwrap())
        .header("origin", "https://evil.example.com");
    assert_eq!(send(&app, foreign).await.status(), StatusCode::FORBIDDEN);
}
