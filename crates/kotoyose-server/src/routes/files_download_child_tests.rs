//! Child の Place の download とテキスト表示。偽の Child が届いた frame を 1 つずつ受けて返す。
use crate::{AdminAuthConfig, build_router, child_hub::ChildHelloInfo, state::AppState};
use axum::{Router, body::Body, http::Request, response::Response};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use http_body_util::BodyExt;
use kotoyose_domain::ConfigV2;
use kotoyose_protocol::{Frame, file_kinds, file_transfer as wire};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::mpsc;
use tower::ServiceExt;

const YAML: &str = "
version: 2
connections:
  remote: {driver: claude, provider: p-remote, on: 'child:desk', auth: {kind: subscription}}
places:
  desk: {on: 'child:desk', roots: ['/w', 'C:\\Users\\a']}
aliases:
  away: {connection: remote, model: m, place: 'child:desk'}
";

const CHUNK: usize = wire::CHUNK_BYTES;

struct World {
    state: Arc<AppState>,
    app: Router,
}

fn world() -> World {
    let state = AppState::with_drivers(
        ConfigV2::from_yaml_str(YAML).unwrap(),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
        HashMap::new(),
    );
    let app = build_router(state.clone());
    World { state, app }
}

struct Desk {
    state: Arc<AppState>,
    frames: mpsc::Receiver<Frame>,
    registration: String,
}

impl Desk {
    fn connect(world: &World, features: &[&str]) -> Self {
        let (tx, frames) = mpsc::channel(64);
        let registration = world.state.child_hub.register_child_with_info(
            "desk",
            tx,
            Some(ChildHelloInfo {
                features: features.iter().map(|f| (*f).into()).collect(),
                ..Default::default()
            }),
        );
        Self {
            state: world.state.clone(),
            frames,
            registration,
        }
    }

    fn current(world: &World) -> Self {
        Self::connect(world, &[wire::DOWNLOAD_FEATURE, "files/1"])
    }

    async fn next(&mut self, kind: &str) -> Frame {
        let frame = tokio::time::timeout(Duration::from_secs(20), self.frames.recv())
            .await
            .expect("a frame")
            .expect("the channel");
        assert_eq!(frame.kind, kind, "{}", frame.payload);
        frame
    }

    async fn quiet(&mut self) {
        let frame = tokio::time::timeout(Duration::from_millis(300), self.frames.recv()).await;
        assert!(!matches!(frame, Ok(Some(_))), "unexpected frame");
    }

    async fn reply(&self, to: &Frame, kind: &str, payload: Value) {
        self.state
            .child_hub
            .handle_incoming_frame(
                "desk",
                Frame {
                    stream: to.stream,
                    kind: kind.into(),
                    payload,
                },
            )
            .await
            .unwrap();
    }

    /// 次の chunk 要求に、`file` の該当部分を返す。要求の offset を返す。
    async fn serve(&mut self, file: &[u8]) -> u64 {
        self.serve_with(file, |_| {}).await
    }

    async fn serve_with(&mut self, file: &[u8], change: impl FnOnce(&mut Value)) -> u64 {
        let frame = self.next(wire::CHUNK).await;
        let offset = frame.payload["offset"].as_u64().unwrap();
        let mut result = result(file, offset as usize);
        change(&mut result);
        self.reply(&frame, wire::CHUNK_RESULT, result).await;
        offset
    }

    async fn refuse(&mut self, reason: &str) {
        let frame = self.next(wire::CHUNK).await;
        let failure = json!({"reason": reason, "message": "child text"});
        self.reply(&frame, wire::CHUNK_ERROR, failure).await;
    }
}

fn result(file: &[u8], offset: usize) -> Value {
    let end = file.len().min(offset + CHUNK);
    json!({
        "data": STANDARD.encode(&file[offset.min(end)..end]),
        "size": file.len(),
        "mtime_ns": 7,
        "identity": "1:2",
        "name": "日本語 メモ.bin",
    })
}

fn body_of(size: usize) -> Vec<u8> {
    (0..size).map(|i| (i % 251) as u8).collect()
}

fn get(app: &Router, endpoint: &str, path: &str) -> tokio::task::JoinHandle<Response> {
    let encoded: String = path.bytes().map(|b| format!("%{b:02X}")).collect();
    let request = Request::builder()
        .uri(format!(
            "http://localhost/admin/places/desk/{endpoint}?path={encoded}"
        ))
        .header("host", "localhost")
        .header("x-kotoyose-admin", "1")
        .body(Body::empty())
        .unwrap();
    let app = app.clone();
    tokio::spawn(async move { app.oneshot(request).await.unwrap() })
}

fn download(world: &World) -> tokio::task::JoinHandle<Response> {
    get(&world.app, "file/download", "/w/a.bin")
}

async fn detail(response: Response) -> (u16, String) {
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let detail = body["detail"]
        .as_str()
        .or_else(|| body["error"]["message"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| body.to_string());
    (status, detail)
}

/// 本文を読み切る。途中で切れたら Err。
async fn read_all(response: Response) -> Result<Vec<u8>, String> {
    response
        .into_body()
        .collect()
        .await
        .map(|body| body.to_bytes().to_vec())
        .map_err(|error| error.to_string())
}

#[tokio::test]
async fn a_file_is_pulled_chunk_by_chunk_with_the_download_headers() {
    let world = world();
    let mut desk = Desk::current(&world);
    for size in [0, 1, CHUNK, CHUNK + 1, CHUNK * 2 + 5] {
        let file = body_of(size);
        let request = download(&world);
        assert_eq!(desk.serve(&file).await, 0);
        let response = request.await.unwrap();
        assert_eq!(response.status(), 200);
        let headers = response.headers().clone();
        assert_eq!(headers["content-length"], size.to_string());
        assert_eq!(headers["content-type"], "application/octet-stream");
        assert_eq!(
            headers["content-disposition"],
            "attachment; filename*=UTF-8''%E6%97%A5%E6%9C%AC%E8%AA%9E%20%E3%83%A1%E3%83%A2.bin"
        );
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(headers["cache-control"], "no-store");
        assert_eq!(headers["accept-ranges"], "none");
        assert_eq!(
            headers["content-security-policy"],
            "sandbox; default-src 'none'"
        );
        let reading = tokio::spawn(read_all(response));
        for index in 1..size.div_ceil(CHUNK).max(1) {
            assert_eq!(desk.serve(&file).await, (index * CHUNK) as u64);
        }
        assert_eq!(reading.await.unwrap().unwrap(), file, "{size}");
        desk.quiet().await;
    }
}

#[tokio::test]
async fn an_image_on_a_child_is_checked_before_it_is_shown() {
    let world = world();
    let mut desk = Desk::current(&world);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(body_of(100));
    let request = get(&world.app, "file/image", "/w/a.png");
    desk.serve(&png).await;
    let response = request.await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "image/png");
    assert_eq!(read_all(response).await.unwrap(), png);

    let request = get(&world.app, "file/image", "/w/a.png");
    desk.serve(b"<html>").await;
    assert_eq!(request.await.unwrap().status(), 415);

    let request = get(&world.app, "file/image", "/w/a.png");
    desk.serve_with(&png, |result| result["size"] = json!(20 * 1024 * 1024 + 1))
        .await;
    assert_eq!(request.await.unwrap().status(), 413);
    desk.quiet().await;
}

#[tokio::test]
async fn the_child_waits_for_the_reader_and_stops_when_it_leaves() {
    let world = world();
    let mut desk = Desk::current(&world);
    let file = body_of(CHUNK * 4);
    let request = download(&world);
    desk.serve(&file).await;
    let mut body = request.await.unwrap().into_body();
    // 本文を読むまで、次の chunk は引かない。
    desk.quiet().await;
    let first = body.frame().await.unwrap().unwrap();
    assert_eq!(first.into_data().unwrap().len(), CHUNK);
    desk.quiet().await;
    let (second, offset) = tokio::join!(body.frame(), desk.serve(&file));
    assert_eq!(offset, CHUNK as u64);
    assert!(second.unwrap().is_ok());
    drop(body);
    desk.quiet().await;
}

#[tokio::test]
async fn a_change_or_a_bad_chunk_cuts_the_body() {
    let world = world();
    let mut desk = Desk::current(&world);
    let file = body_of(CHUNK + 10);
    let changes: [fn(&mut Value); 5] = [
        |r| r["size"] = json!(CHUNK + 11),
        |r| r["mtime_ns"] = json!(8),
        |r| r["identity"] = json!("1:3"),
        |r| r["data"] = json!(STANDARD.encode([0_u8; 9])),
        |r| r["data"] = json!(""),
    ];
    for change in changes {
        let request = download(&world);
        desk.serve(&file).await;
        let reading = tokio::spawn(read_all(request.await.unwrap()));
        desk.serve_with(&file, change).await;
        assert!(reading.await.unwrap().is_err());
    }
    // Child が断った場合も同じ。
    let request = download(&world);
    desk.serve(&file).await;
    let reading = tokio::spawn(read_all(request.await.unwrap()));
    desk.refuse("changed").await;
    assert!(reading.await.unwrap().is_err());
}

#[tokio::test]
async fn a_lost_or_replaced_connection_cuts_the_body_and_gets_no_more_requests() {
    let world = world();
    let file = body_of(CHUNK * 2);

    // 次の chunk を待っている間の切断。
    let mut desk = Desk::current(&world);
    let request = download(&world);
    desk.serve(&file).await;
    let reading = tokio::spawn(read_all(request.await.unwrap()));
    desk.next(wire::CHUNK).await;
    world.state.child_hub.disconnect("desk", &desk.registration);
    assert!(reading.await.unwrap().is_err());

    // chunk の間に、同じ名前の別の接続に替わる。
    let mut old = Desk::current(&world);
    let request = download(&world);
    old.serve(&file).await;
    let response = request.await.unwrap();
    let mut new = Desk::current(&world);
    assert!(read_all(response).await.is_err());
    new.quiet().await;
    old.quiet().await;
}

#[tokio::test(start_paused = true)]
async fn two_downloads_run_at_once_and_a_third_waits_for_a_place() {
    let world = world();
    let mut desk = Desk::current(&world);
    let file = body_of(CHUNK * 2);
    let mut active = Vec::new();
    for _ in 0..2 {
        let request = download(&world);
        desk.serve(&file).await;
        active.push(request.await.unwrap());
    }
    let third = download(&world);
    let (status, message) = detail(third.await.unwrap()).await;
    assert_eq!(status, 503);
    assert_eq!(
        message,
        "Child 'desk' is busy with other downloads. Try again shortly"
    );
    desk.quiet().await;

    // 待っている間に 1 件がやめると、次が通る。
    let waiting = download(&world);
    tokio::time::sleep(Duration::from_secs(1)).await;
    active.pop();
    desk.serve(&file).await;
    assert_eq!(waiting.await.unwrap().status(), 200);
}

#[tokio::test]
async fn refusals_become_a_status_and_a_plain_sentence() {
    let world = world();
    let offline = detail(download(&world).await.unwrap()).await;
    assert_eq!(offline, (503, "Child 'desk' is offline".into()));

    let mut old = Desk::connect(&world, &["files/1"]);
    let outdated = detail(download(&world).await.unwrap()).await;
    assert_eq!(
        outdated,
        (409, "Child 'desk' must be updated to download files".into())
    );
    old.quiet().await;

    let mut desk = Desk::current(&world);
    for (reason, status) in [
        ("outside_roots", 403),
        ("not_found", 404),
        ("invalid", 400),
        ("protected", 403),
        ("too_large", 413),
        ("changed", 409),
        ("something_new", 422),
    ] {
        let request = download(&world);
        desk.refuse(reason).await;
        let (got, message) = detail(request.await.unwrap()).await;
        assert_eq!(got, status, "{reason}");
        assert!(!message.contains("child text"), "{message}");
    }

    // 混んでいるだけなら、送り直す。
    let request = download(&world);
    desk.refuse("busy").await;
    desk.serve(b"ok").await;
    let response = request.await.unwrap();
    assert_eq!(read_all(response).await.unwrap(), b"ok");

    // 最初の応答が、上限を超える大きさや長さの合わない中身でも、ヘッダーは返さない。
    let request = download(&world);
    desk.serve_with(b"ok", |r| r["size"] = json!(wire::MAX_FILE_BYTES + 1))
        .await;
    assert_eq!(detail(request.await.unwrap()).await.0, 413);
    let request = download(&world);
    desk.serve_with(b"ok", |r| r["size"] = json!(3)).await;
    assert_eq!(detail(request.await.unwrap()).await.0, 502);
}

#[tokio::test]
async fn a_name_from_the_child_is_reduced_to_its_last_part() {
    let world = world();
    let mut desk = Desk::current(&world);
    let request = download(&world);
    desk.serve_with(b"ok", |r| r["name"] = json!("..\\..\\a/b.txt"))
        .await;
    let response = request.await.unwrap();
    assert_eq!(
        response.headers()["content-disposition"],
        "attachment; filename*=UTF-8''b.txt"
    );
}

#[tokio::test]
async fn windows_paths_of_a_child_reach_it_unchanged() {
    let world = world();
    let mut desk = Desk::current(&world);
    for path in ["C:\\Users\\a\\メモ.txt", "\\\\server\\share\\a.txt"] {
        let request = get(&world.app, "file/download", path);
        let frame = desk.next(wire::CHUNK).await;
        assert_eq!(frame.payload["path"], path);
        assert_eq!(frame.payload["roots"], json!(["/w", "C:\\Users\\a"]));
        desk.reply(&frame, wire::CHUNK_RESULT, result(b"x", 0))
            .await;
        assert_eq!(request.await.unwrap().status(), 200);

        let request = get(&world.app, "file", path);
        let frame = desk.next(file_kinds::READ).await;
        assert_eq!(frame.payload["path"], path);
        desk.reply(
            &frame,
            file_kinds::READ_ERROR,
            json!({"message": "child text", "reason": "protected"}),
        )
        .await;
        assert_eq!(
            detail(request.await.unwrap()).await,
            (
                403,
                "This file is in a protected location and cannot be opened".into()
            )
        );
    }
    for endpoint in ["file", "file/download"] {
        let request = get(&world.app, endpoint, "Users\\a");
        assert_eq!(detail(request.await.unwrap()).await.0, 400, "{endpoint}");
    }
    desk.quiet().await;
}
