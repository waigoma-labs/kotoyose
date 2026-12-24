//! Child への送り出し。偽の Child が届いた frame を 1 つずつ受けて返す。
//! KOTOYOSE_TEST_DATABASE_URL (使い捨て DB) があれば PostgreSQL で動く。
use crate::{
    ADMIN_OWNER, AdminAuthConfig, build_router,
    child_hub::ChildHelloInfo,
    files::{FileInbox, FileLimits},
    routes::chat_turn::{DelegatedFrom, TurnOrigin, TurnStart, start_turn},
    state::AppState,
};
use axum::{Router, body::Body, http::Request};
use base64::Engine as _;
use http_body_util::BodyExt;
use kotoyose_domain::{ConfigV2, approval::TurnApproval};
use kotoyose_protocol::{Frame, file_adopt, file_transfer as wire};
use kotoyose_storage::{FileRecord, FileState, StoragePool};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::mpsc;
use tower::ServiceExt;

const YAML: &str = "
version: 2
connections:
  remote: {driver: claude, provider: p-remote, on: 'child:desk', auth: {kind: subscription}}
  shared: {driver: claude, provider: p-shared, on: 'child:desk', data_policy: training_allowed, auth: {kind: api_key, env: PATH}}
places:
  host: {on: host}
  desk: {on: 'child:desk'}
aliases:
  away: {connection: remote, model: m, place: 'child:desk'}
  trained: {connection: shared, model: m, place: 'child:desk'}
";

const BOTH: &[&str] = &[wire::FEATURE, wire::REMOVE_FEATURE];
/// 偽の Child の証明書の fingerprint。
const DESK: &str = "desk-fingerprint";

struct World {
    tmp: tempfile::TempDir,
    inbox: PathBuf,
    state: Arc<AppState>,
    app: Router,
}

impl Drop for World {
    /// 受け取り終えたフォルダは書き込めないので、消す前に戻す。
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for entry in std::fs::read_dir(&self.inbox)
                .into_iter()
                .flatten()
                .flatten()
            {
                if entry.path().is_dir() {
                    let mode = std::fs::Permissions::from_mode(0o700);
                    let _ = std::fs::set_permissions(entry.path(), mode);
                }
            }
        }
        let _ = &self.tmp;
    }
}

async fn world(limits: FileLimits) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let inbox = tmp.path().canonicalize().unwrap().join("inbox");
    let pool = match std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        Ok(url) => {
            let pool = sqlx::PgPool::connect(&url).await.unwrap();
            kotoyose_storage::init_schema(&pool).await.unwrap();
            StoragePool::from(pool)
        }
        Err(_) => StoragePool::memory(),
    };
    let mut state = AppState::with_drivers(
        ConfigV2::from_yaml_str(YAML).unwrap(),
        None,
        pool,
        AdminAuthConfig::new("admin", None),
        None,
        HashMap::new(),
    );
    let exclusive = Arc::get_mut(&mut state).unwrap();
    exclusive.files = Arc::new(FileInbox::new(inbox.clone(), limits));
    exclusive
        .files
        .connect(exclusive.child_hub.clone(), exclusive.work.clone());
    let app = build_router(state.clone());
    World {
        tmp,
        inbox,
        state,
        app,
    }
}

/// 偽の Child。
struct Desk {
    state: Arc<AppState>,
    frames: mpsc::Receiver<Frame>,
    registration: String,
}

impl Desk {
    fn connect(world: &World, features: &[&str]) -> Self {
        Self::connect_as(world, features, DESK)
    }

    /// `identity` の証明書を持つ機械を `desk` の名前でつなぐ。
    fn connect_as(world: &World, features: &[&str], identity: &str) -> Self {
        let (tx, frames) = mpsc::channel(64);
        let registration = world.state.child_hub.register_child_identified(
            "desk",
            tx,
            Some(ChildHelloInfo {
                features: features.iter().map(|f| (*f).into()).collect(),
                ..Default::default()
            }),
            identity.to_owned(),
        );
        Self {
            state: world.state.clone(),
            frames,
            registration,
        }
    }

    /// 次の frame。終えた turn の stream を手放すときの `cancel` は読み飛ばす。
    async fn receive(&mut self) -> Frame {
        loop {
            let frame = self.frames.recv().await.expect("the channel");
            if frame.kind != "cancel" {
                return frame;
            }
        }
    }

    async fn next(&mut self, kind: &str) -> Frame {
        let frame = tokio::time::timeout(Duration::from_secs(10), self.receive())
            .await
            .expect("a frame");
        assert_eq!(frame.kind, kind, "{}", frame.payload);
        frame
    }

    async fn quiet(&mut self) {
        let frame = tokio::time::timeout(Duration::from_millis(300), self.receive()).await;
        assert!(frame.is_err(), "unexpected {:?}", frame.map(|f| f.kind));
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

    /// chunk を受け取ったと返し、要求を返す。
    async fn accept(&self, frame: &Frame) -> wire::PutRequest {
        let put: wire::PutRequest = serde_json::from_value(frame.payload.clone()).unwrap();
        let data = base64::engine::general_purpose::STANDARD
            .decode(&put.data)
            .unwrap();
        let mut result = json!({"id": put.id, "received": put.offset + data.len() as u64});
        if put.last {
            result["path"] = json!(child_path(&put.id));
        }
        self.reply(frame, wire::PUT_RESULT, result).await;
        put
    }

    async fn removed(&mut self, id: &str) {
        let frame = self.next(wire::REMOVE).await;
        assert_eq!(frame.payload["id"], id);
        self.reply(&frame, wire::REMOVE_RESULT, json!({"id": id}))
            .await;
    }

    async fn refuse(&self, frame: &Frame, reason: &str) {
        self.reply(
            frame,
            wire::PUT_ERROR,
            json!({"reason": reason, "message": "No room."}),
        )
        .await;
    }
}

fn child_path(id: &str) -> String {
    format!("/srv/desk/received/{id}/a.zip")
}

impl World {
    async fn send(&self, method: &str, path: &str, body: Body) -> (u16, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("http://localhost{path}"))
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1")
            .header("content-type", "application/json")
            .body(body)
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn call(&self, method: &str, path: &str) -> (u16, Value) {
        self.send(method, path, Body::empty()).await
    }

    async fn create(&self, size: usize) -> (u16, Value) {
        let body = json!({"name": "a.zip", "size": size, "place": "desk"});
        self.send("POST", "/admin/files", Body::from(body.to_string()))
            .await
    }

    /// upload して `complete` まで進め、id を返す。
    async fn upload(&self, bytes: Vec<u8>) -> String {
        let (status, body) = self.create(bytes.len()).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["machine"], "child:desk");
        let id = body["id"].as_str().unwrap().to_owned();
        if !bytes.is_empty() {
            let path = format!("/admin/files/{id}/content?offset=0");
            let (status, body) = self.send("PUT", &path, Body::from(bytes)).await;
            assert_eq!(status, 200, "{body}");
        }
        let (status, body) = self
            .call("POST", &format!("/admin/files/{id}/complete"))
            .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["state"], "delivering");
        id
    }

    async fn status(&self, id: &str) -> Value {
        let (status, body) = self.call("GET", &format!("/admin/files/{id}")).await;
        assert_eq!(status, 200, "{body}");
        body
    }

    async fn wait_state(&self, id: &str, state: &str) -> Value {
        for _ in 0..500 {
            let body = self.status(id).await;
            if body["state"] == state {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{id} did not become {state}: {}", self.status(id).await);
    }

    /// 送り終えた task が表から外れるのを待つ。
    async fn settled(&self, id: &str) {
        for _ in 0..500 {
            if !self.state.files.tracks_delivery(id) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the transfer of {id} does not end");
    }

    async fn row(&self, id: &str) -> FileRecord {
        self.state
            .sessions
            .get_file(ADMIN_OWNER, id)
            .await
            .unwrap()
            .unwrap()
    }

    /// 失敗の理由を返す。
    async fn failure(&self, id: &str) -> String {
        let body = self.wait_state(id, "failed").await;
        body["delivery"]["failure"]["reason"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn host_copy_gone(&self, id: &str) {
        for _ in 0..500 {
            if !self.inbox.join(id).exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the Host copy of {id} stays");
    }
}

#[tokio::test]
async fn a_child_that_cannot_receive_is_refused_with_the_reason() {
    let world = world(FileLimits::default()).await;
    let detail = async || {
        let (status, body) = world.create(1).await;
        assert_eq!(status, 422, "{body}");
        body["detail"].as_str().unwrap().to_owned()
    };
    assert_eq!(detail().await, "desk is offline.");
    let _old = Desk::connect(&world, &[]);
    assert_eq!(
        detail().await,
        "Update the Child app on desk to attach files."
    );
    let _closed = Desk::connect(&world, &[wire::REMOVE_FEATURE]);
    assert_eq!(
        detail().await,
        "desk does not accept files. Turn on \"Receive files from the Host\" in its settings."
    );
    let _open = Desk::connect(&world, BOTH);
    let (status, body) = world.create(wire::MAX_FILE_BYTES as usize + 1).await;
    assert_eq!(status, 413, "{body}");
}

#[tokio::test]
async fn a_file_is_sent_one_chunk_at_a_time_and_the_host_copy_is_removed() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let bytes: Vec<u8> = (0..wire::CHUNK_BYTES + 10).map(|n| n as u8).collect();
    let id = world.upload(bytes.clone()).await;

    let first = desk.next(wire::PUT).await;
    // 応答するまで次は来ない。`complete` を繰り返しても、二重には送らない。
    let (status, body) = world
        .call("POST", &format!("/admin/files/{id}/complete"))
        .await;
    assert_eq!((status, &body["state"]), (200, &json!("delivering")));
    desk.quiet().await;
    assert!(world.inbox.join(&id).exists());
    let first = desk.accept(&first).await;
    assert_eq!((first.offset, first.last), (0, false));
    let second = desk.next(wire::PUT).await;
    let body = world.status(&id).await;
    assert_eq!(
        body["delivery"],
        json!({"sent": wire::CHUNK_BYTES, "failure": null})
    );
    let second = desk.accept(&second).await;
    assert_eq!(
        (second.offset, second.last),
        (wire::CHUNK_BYTES as u64, true)
    );
    assert_eq!(second.size, bytes.len() as u64);
    let sent: Vec<u8> = [first.data, second.data]
        .iter()
        .flat_map(|data| {
            base64::engine::general_purpose::STANDARD
                .decode(data)
                .unwrap()
        })
        .collect();
    assert!(sent == bytes);

    let body = world.wait_state(&id, "ready").await;
    assert_eq!(
        body["delivery"],
        json!({"sent": bytes.len(), "failure": null})
    );
    world.host_copy_gone(&id).await;
    world.settled(&id).await;
    let row = world
        .state
        .sessions
        .get_file(ADMIN_OWNER, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.path.as_deref(), Some(child_path(&id).as_str()));
    let copy = world
        .state
        .files
        .child_copy(&world.state.sessions, &row, "desk")
        .await;
    assert_eq!(copy, Some(child_path(&id)));
    let other = world
        .state
        .files
        .child_copy(&world.state.sessions, &row, "lap")
        .await;
    assert_eq!(other, None);

    let (status, body) = world
        .call("POST", &format!("/admin/files/{id}/deliver"))
        .await;
    assert_eq!((status, &body["state"]), (202, &json!("ready")));
    // 送り終えた後の `complete` は、もう一度は送らない (送ると Child の分まで消えうる)。
    let (status, body) = world
        .call("POST", &format!("/admin/files/{id}/complete"))
        .await;
    assert_eq!((status, &body["state"]), (200, &json!("ready")));
    desk.quiet().await;

    // 会話を消すと、Child からも消す。
    let sessions = &world.state.sessions;
    let conversation = format!("child-files-{id}");
    sessions
        .record_received(kotoyose_storage::InteractionRecord {
            conversation_key: Some(conversation.clone()),
            api_key_name: Some(ADMIN_OWNER.into()),
            model: "away".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(
        sessions
            .link_file(&conversation, &id, chrono::Utc::now())
            .await
            .unwrap()
    );
    let deleted = sessions
        .delete_session_with_files(&conversation)
        .await
        .unwrap();
    world.state.files.remove(sessions, &deleted.files).await;
    desk.removed(&id).await;
}

#[tokio::test]
async fn busy_waits_and_an_already_received_file_is_removed_and_sent_again() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let id = world.upload(Vec::new()).await;
    let put = desk.next(wire::PUT).await;
    desk.refuse(&put, "busy").await;
    let put = desk.next(wire::PUT).await;
    desk.refuse(&put, "unavailable").await;
    let put = desk.next(wire::PUT).await;
    desk.refuse(&put, "exists").await;
    desk.removed(&id).await;
    let put = desk.next(wire::PUT).await;
    let put = desk.accept(&put).await;
    assert_eq!((put.offset, put.size, put.last), (0, 0, true));
    world.wait_state(&id, "ready").await;
}

#[tokio::test]
async fn a_failed_delivery_keeps_the_host_copy_and_can_be_retried() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let id = world.upload(b"payload".to_vec()).await;
    let put = desk.next(wire::PUT).await;
    desk.refuse(&put, "quota").await;
    desk.removed(&id).await;
    let body = world.wait_state(&id, "failed").await;
    assert_eq!(
        body["delivery"],
        json!({"sent": 0, "failure": {"reason": "quota", "message": "No room."}})
    );
    assert!(world.inbox.join(&id).join("a.zip").exists());

    let deliver = format!("/admin/files/{id}/deliver");
    let (status, body) = world.call("POST", &deliver).await;
    assert_eq!((status, &body["state"]), (202, &json!("delivering")));
    desk.next(wire::PUT).await;
    // 応答を待つ間に切れる。
    world.state.child_hub.disconnect("desk", &desk.registration);
    let body = world.wait_state(&id, "failed").await;
    assert_eq!(body["delivery"]["failure"]["reason"], "disconnected");

    let mut desk = Desk::connect(&world, BOTH);
    let (status, _) = world.call("POST", &deliver).await;
    assert_eq!(status, 202);
    let put = desk.next(wire::PUT).await;
    assert_eq!(desk.accept(&put).await.offset, 0);
    world.wait_state(&id, "ready").await;
    world.host_copy_gone(&id).await;
}

#[tokio::test]
async fn deleting_during_a_transfer_removes_after_the_reply() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let id = world.upload(vec![1; wire::CHUNK_BYTES + 1]).await;
    let put = desk.next(wire::PUT).await;
    let (status, _) = world.call("DELETE", &format!("/admin/files/{id}")).await;
    assert_eq!(status, 204);
    // `file_put` の応答を待っている間は、`file_remove` を送らない。
    desk.quiet().await;
    desk.accept(&put).await;
    desk.removed(&id).await;
    desk.quiet().await;
    world.host_copy_gone(&id).await;
}

#[tokio::test]
async fn one_child_receives_two_files_at_a_time() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let ids = [
        world.upload(b"one".to_vec()).await,
        world.upload(b"two".to_vec()).await,
        world.upload(b"three".to_vec()).await,
    ];
    let first = desk.next(wire::PUT).await;
    let second = desk.next(wire::PUT).await;
    desk.quiet().await;
    desk.accept(&first).await;
    let third = desk.next(wire::PUT).await;
    desk.accept(&second).await;
    desk.accept(&third).await;
    for id in &ids {
        world.wait_state(id, "ready").await;
    }
}

#[tokio::test]
async fn expiry_removes_the_file_from_the_child() {
    let world = world(FileLimits {
        retention: Duration::ZERO,
        ..FileLimits::default()
    })
    .await;
    let mut desk = Desk::connect(&world, BOTH);
    let id = world.upload(b"payload".to_vec()).await;
    let put = desk.next(wire::PUT).await;
    // 送っている間は期限で消さない。
    world.state.files.sweep(&world.state.sessions).await;
    assert_eq!(world.status(&id).await["state"], "delivering");
    desk.accept(&put).await;
    world.wait_state(&id, "ready").await;
    world.settled(&id).await;
    world.state.files.sweep(&world.state.sessions).await;
    desk.removed(&id).await;
}

#[tokio::test]
async fn a_delivery_cut_by_a_restart_is_failed_and_can_be_retried() {
    let world = world(FileLimits::default()).await;
    // 前の実行: 受け取り終えて `delivering` のまま止まる。
    let previous = FileInbox::new(world.inbox.clone(), FileLimits::default());
    let sessions = &world.state.sessions;
    let started = previous
        .begin(sessions, ADMIN_OWNER, "a.zip", 0, ("child:desk", DESK))
        .await
        .unwrap();
    let (_, file_state, _) = previous
        .complete(sessions, ADMIN_OWNER, &started.id)
        .await
        .unwrap();
    assert_eq!(file_state, FileState::Delivering);
    drop(previous);

    let body = world.status(&started.id).await;
    assert_eq!(body["state"], "failed");
    assert_eq!(body["delivery"]["failure"]["reason"], "interrupted");
    let deliver = format!("/admin/files/{}/deliver", started.id);
    let mut desk = Desk::connect(&world, BOTH);
    let (status, _) = world.call("POST", &deliver).await;
    assert_eq!(status, 202);
    let put = desk.next(wire::PUT).await;
    desk.accept(&put).await;
    world.wait_state(&started.id, "ready").await;
    world.host_copy_gone(&started.id).await;
}

impl World {
    /// 送り終えて `ready` になったファイルを 1 つ置く。
    async fn delivered(&self, desk: &mut Desk) -> String {
        let id = self.upload(b"payload".to_vec()).await;
        let put = desk.next(wire::PUT).await;
        desk.accept(&put).await;
        self.wait_state(&id, "ready").await;
        id
    }

    /// 管理画面の送信を別の task で始める。Child が応答するまで終わらない。
    fn chat(&self, key: &str, body: Value) -> tokio::task::JoinHandle<(u16, String)> {
        let mut turn = json!({"stream": false, "messages": [{"role": "user", "content": "look"}]});
        for (name, value) in body.as_object().unwrap() {
            turn[name] = value.clone();
        }
        let request = Request::builder()
            .method("POST")
            .uri("http://localhost/admin/chat/completions")
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1")
            .header("x-conversation-key", key)
            .header("content-type", "application/json")
            .body(Body::from(turn.to_string()))
            .unwrap();
        let (app, state, key) = (self.app.clone(), self.state.clone(), key.to_owned());
        tokio::spawn(async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status().as_u16();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            until_free(&state, &key).await;
            (status, String::from_utf8_lossy(&bytes).into_owned())
        })
    }

    /// Child が受けた turn を返して終わらせ、送信の要求を返す。
    async fn answered(&self, desk: &mut Desk, key: &str, body: Value) -> Value {
        let run = self.chat(key, body);
        let turn = desk.next("turn").await;
        desk.reply(&turn, "done", json!({})).await;
        let (status, body) = run.await.unwrap();
        assert_eq!(status, 200, "{body}");
        turn.payload
    }

    /// Child へ届く前に断られる送信の文。
    async fn refused(&self, desk: &mut Desk, key: &str, body: Value) -> String {
        let (status, body) = self.chat(key, body).await.unwrap();
        assert_eq!(status, 422, "{body}");
        desk.quiet().await;
        body
    }

    async fn has_files(&self, key: &str) -> bool {
        let (status, body) = self.call("GET", &format!("/admin/sessions/{key}")).await;
        assert_eq!(status, 200, "{body}");
        body["has_files"].as_bool().expect("has_files")
    }

    async fn start(&self, key: &str, model: &str, origin: TurnOrigin, extra: Value) {
        let mut body = json!({"model": model, "stream": true,
            "messages": [{"role": "user", "content": "work"}]});
        for (name, value) in extra.as_object().unwrap() {
            body[name] = value.clone();
        }
        start_turn(
            self.state.clone(),
            TurnStart {
                policy: None,
                owner: ADMIN_OWNER.into(),
                conversation_key: key.into(),
                body: serde_json::from_value(body).unwrap(),
                approvals: false,
                origin,
                default_timeout_seconds: None,
            },
        )
        .await
        .unwrap();
    }
}

/// Child は完了の前に止まった turn のセッションも知らせる。次の turn はそこから続ける。
#[tokio::test]
async fn a_child_turn_that_failed_midway_is_continued_in_its_session() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let key = key();
    let run = world.chat(&key, json!({"model": "away"}));
    let turn = desk.next("turn").await;
    assert!(
        turn.payload
            .get("resume_session_id")
            .is_none_or(Value::is_null)
    );
    desk.reply(
        &turn,
        kotoyose_protocol::TURN_SESSION,
        json!({"runtime_session_id": "midway"}),
    )
    .await;
    desk.reply(
        &turn,
        "error",
        json!({"code": "process_failed", "message": "x"}),
    )
    .await;
    run.await.unwrap();
    until_free(&world.state, &key).await;
    let next = world
        .answered(&mut desk, &key, json!({"model": "away"}))
        .await;
    assert_eq!(next["resume_session_id"], "midway", "{next}");
}

async fn until_free(state: &AppState, key: &str) {
    for _ in 0..1000 {
        if !state.turns.is_reserved(ADMIN_OWNER, key) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the turn of {key} does not end");
}

fn key() -> String {
    format!("child-turn-{}", uuid::Uuid::new_v4())
}

fn ids(value: &Value) -> Vec<String> {
    let mut ids: Vec<String> = serde_json::from_value(value.clone()).unwrap_or_default();
    ids.sort();
    ids
}

fn sorted(ids: &[&String]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(|id| (*id).clone()).collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn a_child_turn_names_its_files_and_the_earlier_ones_on_that_child() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let (first, second) = (
        world.delivered(&mut desk).await,
        world.delivered(&mut desk).await,
    );
    let conversation = key();
    let turn = world
        .answered(
            &mut desk,
            &conversation,
            json!({"model": "away", "files": [first]}),
        )
        .await;
    assert_eq!(turn["files"], json!([first]));
    assert_eq!(turn.get("earlier_files"), None);
    let text = turn["prompt"].to_string();
    assert!(text.contains(&child_path(&first)), "{text}");
    assert!(world.has_files(&conversation).await);

    let turn = world
        .answered(
            &mut desk,
            &conversation,
            json!({"model": "away", "files": [second]}),
        )
        .await;
    assert_eq!(turn["files"], json!([second]));
    assert_eq!(turn["earlier_files"], json!([first]));
    let turn = world
        .answered(&mut desk, &conversation, json!({"model": "away"}))
        .await;
    assert_eq!(turn.get("files"), None);
    assert_eq!(ids(&turn["earlier_files"]), sorted(&[&first, &second]));

    // 別の Child にあるファイルは、この Child の turn には載せない。
    let elsewhere = world
        .state
        .files
        .begin(
            &world.state.sessions,
            ADMIN_OWNER,
            "a.zip",
            0,
            ("child:lap", DESK),
        )
        .await
        .unwrap()
        .id;
    let sessions = &world.state.sessions;
    world
        .state
        .files
        .complete(sessions, ADMIN_OWNER, &elsewhere)
        .await
        .unwrap();
    assert!(
        sessions
            .file_delivered(&elsewhere, "/lap/a.zip", chrono::Utc::now())
            .await
            .unwrap()
    );
    let parent = key();
    for id in [&first, &elsewhere] {
        sessions
            .link_file(&parent, id, chrono::Utc::now())
            .await
            .unwrap();
    }
    sessions
        .record_received(kotoyose_storage::InteractionRecord {
            conversation_key: Some(parent.clone()),
            api_key_name: Some(ADMIN_OWNER.into()),
            model: "away".into(),
            metadata: json!({"attached_files": [{"id": first}, {"id": elsewhere}]}),
            ..Default::default()
        })
        .await
        .unwrap();
    // 委譲の子は、同じ機械の親のファイルだけ。学習されうる接続の子には渡さない。
    for (model, expected) in [("away", Some(json!([first]))), ("trained", None)] {
        let child = key();
        let origin = TurnOrigin::Delegated(DelegatedFrom {
            parent_conversation_key: parent.clone(),
            parent_turn_id: "turn".into(),
            parent_alias: "away".into(),
            task_id: "task".into(),
            mode: "delegate",
            scope: "conversation",
            advice: None,
        });
        world.start(&child, model, origin, json!({})).await;
        let turn = desk.next("turn").await;
        assert_eq!(
            turn.payload.get("earlier_files").cloned(),
            expected,
            "{model}"
        );
        desk.reply(&turn, "done", json!({})).await;
        until_free(&world.state, &child).await;
    }
}

#[tokio::test]
async fn a_training_connection_needs_consent_while_the_child_holds_files() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let file = world.delivered(&mut desk).await;
    let conversation = key();
    let consent = json!({"allow_training_workspace": true});
    let detail = world
        .refused(
            &mut desk,
            &conversation,
            json!({"model": "trained", "files": [file]}),
        )
        .await;
    assert!(
        detail.contains("working folder") || detail.contains("folder"),
        "{detail}"
    );
    let turn = world
        .answered(
            &mut desk,
            &conversation,
            json!({"model": "trained", "files": [file], "selection": consent}),
        )
        .await;
    assert_eq!(turn["files"], json!([file]));
    // Child の同意は、ファイルを渡してよいかだけに使う。
    assert!(turn.get("cwd").is_none_or(Value::is_null), "{turn}");

    let detail = world
        .refused(&mut desk, &conversation, json!({"model": "trained"}))
        .await;
    assert!(detail.contains("files on this Child"), "{detail}");
    let turn = world
        .answered(
            &mut desk,
            &conversation,
            json!({"model": "trained", "selection": consent}),
        )
        .await;
    assert_eq!(turn["earlier_files"], json!([file]));
    // 分岐先は本文と結び付きを写すので、同じく同意が要る (Child には何も届かない)。
    let (status, body) = world
        .chat(
            &key(),
            json!({"model": "trained", "rewind": {"source_session": conversation}}),
        )
        .await
        .unwrap();
    assert!(body.contains("files on this Child"), "{status} {body}");
    desk.quiet().await;
    // ファイルの無い会話は、今までどおり同意なしで使える。
    let turn = world
        .answered(&mut desk, &key(), json!({"model": "trained"}))
        .await;
    assert_eq!(turn.get("earlier_files"), None);
}

#[tokio::test]
async fn an_old_child_gets_no_file_ids() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let file = world.delivered(&mut desk).await;
    let conversation = key();
    world
        .answered(
            &mut desk,
            &conversation,
            json!({"model": "away", "files": [file]}),
        )
        .await;
    let mut old = Desk::connect(&world, &[]);
    let detail = world
        .refused(
            &mut old,
            &conversation,
            json!({"model": "away", "files": [file]}),
        )
        .await;
    assert!(detail.contains("Update the Child app"), "{detail}");
    let turn = world
        .answered(&mut old, &conversation, json!({"model": "away"}))
        .await;
    assert_eq!(turn.get("earlier_files"), None);
    // 受け取りを切った Child も、持っているファイルは見せる。
    let mut closed = Desk::connect(&world, &[wire::REMOVE_FEATURE]);
    let turn = world
        .answered(&mut closed, &conversation, json!({"model": "away"}))
        .await;
    assert_eq!(turn["earlier_files"], json!([file]));
}

const LOST: &str = "An attached file is no longer on this computer. Attach it again.";

#[tokio::test]
async fn a_file_the_child_lost_asks_to_attach_it_again() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let file = world.delivered(&mut desk).await;
    let conversation = key();
    let run = world.chat(&conversation, json!({"model": "away", "files": [file]}));
    let turn = desk.next("turn").await;
    desk.reply(&turn, "error", json!({"message": LOST})).await;
    let (status, body) = run.await.unwrap();
    assert!(status >= 400 || body.contains("error"), "{status} {body}");
    assert!(
        body.contains("desk no longer has an attached file. Attach it again."),
        "{status} {body}"
    );
    let row = world.status(&file).await;
    assert_eq!(row["state"], "failed");
    assert_eq!(row["delivery"]["failure"]["reason"], "gone");
    assert!(!world.has_files(&conversation).await);
    let detail = world
        .refused(
            &mut desk,
            &conversation,
            json!({"model": "away", "files": [file]}),
        )
        .await;
    assert!(detail.contains("no longer available"), "{detail}");
    let (status, body) = world
        .call("POST", &format!("/admin/files/{file}/deliver"))
        .await;
    assert_eq!(status, 409, "{body}");
}

#[tokio::test]
async fn a_queued_child_file_keeps_its_consent_without_a_folder_and_a_loss_holds_the_queue() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let file = world.delivered(&mut desk).await;
    let conversation = key();
    let consent = json!({"allow_training_workspace": true});
    world
        .start(
            &conversation,
            "trained",
            TurnOrigin::Direct,
            json!({"selection": consent}),
        )
        .await;
    let running = desk.next("turn").await;
    let path = format!("/admin/chat/queue/{conversation}");
    let settings = json!({"model": "trained", "approvals": false, "selection": consent});
    let item = json!({"content": "", "settings": settings, "files": [file]});
    let (status, body) = world
        .send("POST", &path, Body::from(item.to_string()))
        .await;
    assert_eq!(status, 201, "{body}");
    desk.reply(&running, "done", json!({})).await;

    let queued = desk.next("turn").await;
    assert_eq!(queued.payload["files"], json!([file]));
    let item = json!({"content": "next", "settings": settings});
    let (status, body) = world
        .send("POST", &path, Body::from(item.to_string()))
        .await;
    assert_eq!(status, 201, "{body}");
    desk.reply(&queued, "error", json!({"message": LOST})).await;
    until_free(&world.state, &conversation).await;
    for _ in 0..500 {
        let (_, body) = world.call("GET", &path).await;
        if !body["held"].is_null() {
            assert_eq!(body["items"].as_array().unwrap().len(), 1, "{body}");
            desk.quiet().await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the queue is not held");
}

#[tokio::test]
async fn a_restart_stops_a_transfer_between_chunks() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    for update_waiting in [false, true] {
        let id = world.upload(vec![1; wire::CHUNK_BYTES + 1]).await;
        let put = desk.next(wire::PUT).await;
        if update_waiting {
            world.state.work.set_update_waiting(true);
        } else {
            world.state.work.drain(true);
        }
        desk.accept(&put).await;
        desk.removed(&id).await;
        let body = world.wait_state(&id, "failed").await;
        assert_eq!(body["delivery"]["failure"]["reason"], "restarting");
        // 再起動を待たせない。
        for _ in 0..500 {
            if world.state.work.count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(world.state.work.count(), 0);
        assert!(world.inbox.join(&id).join("a.zip").exists());
        world.state.work.drain(false);
        world.state.work.set_update_waiting(false);
        let (status, _) = world
            .call("POST", &format!("/admin/files/{id}/deliver"))
            .await;
        assert_eq!(status, 202);
        for _ in 0..2 {
            let put = desk.next(wire::PUT).await;
            desk.accept(&put).await;
        }
        world.wait_state(&id, "ready").await;
    }
}

#[tokio::test]
async fn a_delivering_row_without_a_task_is_failed_and_can_be_sent_again() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let sessions = &world.state.sessions;
    let abandoned = async || {
        let id = world
            .state
            .files
            .begin(sessions, ADMIN_OWNER, "a.zip", 0, ("child:desk", DESK))
            .await
            .unwrap()
            .id;
        world
            .state
            .files
            .complete(sessions, ADMIN_OWNER, &id)
            .await
            .unwrap();
        id
    };
    let seen = abandoned().await;
    let body = world.status(&seen).await;
    assert_eq!(body["state"], "failed");
    assert_eq!(body["delivery"]["failure"]["reason"], "interrupted");
    // 画面が読む前に送り直しを求めても同じ。
    let resent = abandoned().await;
    for id in [&seen, &resent] {
        let (status, body) = world
            .call("POST", &format!("/admin/files/{id}/deliver"))
            .await;
        assert_eq!((status, &body["state"]), (202, &json!("delivering")));
        let put = desk.next(wire::PUT).await;
        desk.accept(&put).await;
        world.wait_state(id, "ready").await;
    }
}

/// 同じ名前で登録し直した別の機械。
const OTHER: &str = "other-fingerprint";

#[tokio::test]
async fn a_retry_does_not_send_to_another_computer_with_the_same_name() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let id = world.upload(b"payload".to_vec()).await;
    let put = desk.next(wire::PUT).await;
    desk.refuse(&put, "quota").await;
    desk.removed(&id).await;
    world.wait_state(&id, "failed").await;

    let deliver = format!("/admin/files/{id}/deliver");
    let mut other = Desk::connect_as(&world, BOTH, OTHER);
    let (status, body) = world.call("POST", &deliver).await;
    assert_eq!(status, 409, "{body}");
    let detail = body["detail"].as_str().unwrap();
    assert!(detail.contains("Attach the file again."), "{detail}");
    // 行を消しても、別の機械には何も送らない。
    let (status, _) = world.call("DELETE", &format!("/admin/files/{id}")).await;
    assert_eq!(status, 204);
    other.quiet().await;
}

#[tokio::test]
async fn a_computer_swapped_while_a_file_waits_for_its_turn_gets_nothing() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let ids = [
        world.upload(b"one".to_vec()).await,
        world.upload(b"two".to_vec()).await,
        world.upload(b"three".to_vec()).await,
    ];
    desk.next(wire::PUT).await;
    desk.next(wire::PUT).await;
    let mut other = Desk::connect_as(&world, BOTH, OTHER);
    let mut reasons = Vec::new();
    for id in &ids {
        reasons.push(world.failure(id).await);
    }
    reasons.sort();
    assert_eq!(reasons, ["disconnected", "disconnected", "replaced"]);
    other.quiet().await;
}

#[tokio::test]
async fn a_computer_swapped_between_chunks_gets_nothing() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let id = world.upload(vec![1; wire::CHUNK_BYTES + 1]).await;
    let put = desk.next(wire::PUT).await;
    desk.accept(&put).await;
    let mut other = Desk::connect_as(&world, BOTH, OTHER);
    assert_eq!(world.failure(&id).await, "disconnected");
    other.quiet().await;
}

#[tokio::test]
async fn an_offset_mismatch_sends_once_more_from_the_start() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let id = world.upload(vec![1; wire::CHUNK_BYTES + 1]).await;
    let put = desk.next(wire::PUT).await;
    desk.accept(&put).await;
    let put = desk.next(wire::PUT).await;
    desk.refuse(&put, "offset_mismatch").await;
    let put = desk.next(wire::PUT).await;
    assert_eq!(desk.accept(&put).await.offset, 0);
    let put = desk.next(wire::PUT).await;
    // 2 回目は送り直さない。
    desk.refuse(&put, "offset_mismatch").await;
    desk.removed(&id).await;
    assert_eq!(world.failure(&id).await, "offset_mismatch");
}

#[tokio::test]
async fn a_chunk_without_an_answer_times_out() {
    let world = world(FileLimits::default()).await;
    world
        .state
        .files
        .set_reply_timeout(Duration::from_millis(100));
    let mut desk = Desk::connect(&world, BOTH);
    let id = world.upload(vec![1; wire::CHUNK_BYTES + 1]).await;
    desk.next(wire::PUT).await;
    desk.next(wire::PUT_CANCEL).await;
    desk.removed(&id).await;
    assert_eq!(world.failure(&id).await, "timeout");
}

#[tokio::test]
async fn turning_receiving_off_or_losing_the_host_copy_fails_the_delivery() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let id = world.upload(vec![1; wire::CHUNK_BYTES + 1]).await;
    let put = desk.next(wire::PUT).await;
    desk.accept(&put).await;
    let put = desk.next(wire::PUT).await;
    desk.refuse(&put, "disabled").await;
    desk.removed(&id).await;
    assert_eq!(world.failure(&id).await, "disabled");

    // 受け取り終えたフォルダは書き込めないので、戻してから消す。
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(world.inbox.join(&id), mode).unwrap();
    }
    std::fs::remove_file(world.inbox.join(&id).join("a.zip")).unwrap();
    let (status, body) = world
        .call("POST", &format!("/admin/files/{id}/deliver"))
        .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(
        body["detail"],
        "The Host no longer has this file. Attach it again."
    );
    desk.quiet().await;
}

/// 受け取った分を台帳に書けないと、Child の分を残して失敗にする。行を消したときに消す。
#[tokio::test]
async fn an_unrecorded_delivery_keeps_the_childs_file_until_the_row_is_deleted() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    world.state.files.fail_recording();
    for delete_before_reply in [false, true] {
        let id = world.upload(b"payload".to_vec()).await;
        let put = desk.next(wire::PUT).await;
        let delete = format!("/admin/files/{id}");
        if delete_before_reply {
            assert_eq!(world.call("DELETE", &delete).await.0, 204);
        }
        desk.accept(&put).await;
        if !delete_before_reply {
            assert_eq!(world.failure(&id).await, "storage");
            desk.quiet().await;
            assert_eq!(world.call("DELETE", &delete).await.0, 204);
        }
        desk.removed(&id).await;
        desk.quiet().await;
    }
}

/// Child が受け取り終え、台帳に `ready` を書いた後、task が終わる前に行が消される。
#[tokio::test]
async fn deleting_as_a_transfer_finishes_still_removes_the_childs_file() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let id = world.upload(b"payload".to_vec()).await;
    let put = desk.next(wire::PUT).await;
    // Host の実体を消すところで task を止める。
    let held = world.state.files.hold().await;
    desk.accept(&put).await;
    for _ in 0..500 {
        if world.row(&id).await.state == FileState::Ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let row = world.row(&id).await;
    assert_eq!(row.state, FileState::Ready);
    assert!(world.state.files.tracks_delivery(&id));
    world.state.files.discard_delivery(&row);
    drop(held);
    desk.removed(&id).await;
    desk.quiet().await;
}

#[tokio::test]
async fn a_file_deleted_while_waiting_for_its_turn_is_never_sent() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let ids = [
        world.upload(b"one".to_vec()).await,
        world.upload(b"two".to_vec()).await,
        world.upload(b"three".to_vec()).await,
    ];
    let first = desk.next(wire::PUT).await;
    let second = desk.next(wire::PUT).await;
    let sending = [&first, &second].map(|frame| frame.payload["id"].clone());
    let waiting = ids.iter().find(|id| !sending.contains(&json!(id))).unwrap();
    let (status, _) = world
        .call("DELETE", &format!("/admin/files/{waiting}"))
        .await;
    assert_eq!(status, 204);
    desk.accept(&first).await;
    desk.removed(waiting).await;
    desk.accept(&second).await;
    desk.quiet().await;
}

#[tokio::test]
async fn files_stay_with_the_computer_they_were_attached_to() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let file = world.delivered(&mut desk).await;
    world.settled(&file).await;
    assert_eq!(world.row(&file).await.identity, DESK);
    let conversation = key();
    let attach = json!({"model": "away", "files": [file]});
    world
        .answered(&mut desk, &conversation, attach.clone())
        .await;

    let mut other = Desk::connect_as(&world, BOTH, OTHER);
    let row = world.row(&file).await;
    let copy = world
        .state
        .files
        .child_copy(&world.state.sessions, &row, "desk")
        .await;
    assert_eq!(copy, None);
    let detail = world
        .refused(&mut other, &conversation, attach.clone())
        .await;
    assert!(detail.contains("no longer available"), "{detail}");
    let turn = world
        .answered(&mut other, &conversation, json!({"model": "away"}))
        .await;
    assert_eq!(turn.get("earlier_files"), None);
    // 本文の path は残り、登録し直したのが同じ機械かもしれないので、同意の要否は変えない。
    assert!(world.has_files(&conversation).await);
    let detail = world
        .refused(&mut other, &conversation, json!({"model": "trained"}))
        .await;
    assert!(detail.contains("files on this Child"), "{detail}");

    let mut desk = Desk::connect(&world, BOTH);
    let turn = world
        .answered(&mut desk, &conversation, json!({"model": "away"}))
        .await;
    assert_eq!(turn["earlier_files"], json!([file]));

    // 照合した後に入れ替わった接続には、turn の開始要求を届けない。
    let mut other = Desk::connect_as(&world, BOTH, OTHER);
    let start = serde_json::from_value(json!({"alias": "away", "prompt": "x"})).unwrap();
    let dispatched = world
        .state
        .child_hub
        .dispatch_turn_with_reference(
            "desk",
            start,
            None,
            TurnApproval::Legacy {
                surface: Default::default(),
                approval: Default::default(),
            },
            Default::default(),
            Default::default(),
            Some(DESK),
        )
        .await;
    assert!(dispatched.is_err());
    other.quiet().await;
}

/// 身元を残す前の行と、身元の分からない接続。
#[tokio::test]
async fn a_row_or_a_connection_without_an_identity_is_not_used() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, BOTH);
    let sessions = &world.state.sessions;
    let old = world
        .state
        .files
        .begin(sessions, ADMIN_OWNER, "a.zip", 0, ("child:desk", ""))
        .await
        .unwrap()
        .id;
    world
        .state
        .files
        .complete(sessions, ADMIN_OWNER, &old)
        .await
        .unwrap();
    assert!(
        sessions
            .file_delivered(&old, &child_path(&old), chrono::Utc::now())
            .await
            .unwrap()
    );
    world
        .refused(&mut desk, &key(), json!({"model": "away", "files": [old]}))
        .await;
    let (status, _) = world.call("DELETE", &format!("/admin/files/{old}")).await;
    assert_eq!(status, 204);
    desk.quiet().await;

    let (tx, _frames) = mpsc::channel(1);
    world.state.child_hub.register_child_with_info(
        "desk",
        tx,
        Some(ChildHelloInfo {
            features: BOTH.iter().map(|f| (*f).into()).collect(),
            ..Default::default()
        }),
    );
    let (status, body) = world.create(1).await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"],
        "desk cannot be identified. Register it again to attach files."
    );
}

const ADOPTS: &[&str] = &[wire::FEATURE, wire::REMOVE_FEATURE, file_adopt::FEATURE];

fn sha() -> String {
    "a".repeat(64)
}

impl Desk {
    /// 受け口の依頼を受けて作れたと返し、id を返す。
    async fn expected(&mut self) -> String {
        let frame = self.next(file_adopt::EXPECT).await;
        let id = frame.payload["id"].as_str().unwrap().to_owned();
        self.reply(&frame, file_adopt::EXPECT_RESULT, json!({"id": id}))
            .await;
        id
    }

    async fn adopted(&self, frame: &Frame) {
        let id = frame.payload["id"].as_str().unwrap();
        let result = json!({"id": id, "path": child_path(id)});
        self.reply(frame, file_adopt::ADOPT_RESULT, result).await;
    }
}

impl World {
    /// 直接渡しを頼む `POST /admin/files`。Child が受け口に答えるまで終わらないので、別の task で送る。
    fn ask_direct(&self, place: &str, size: usize) -> tokio::task::JoinHandle<(u16, Value)> {
        let body = json!({"name": "a.zip", "size": size, "place": place, "direct": true});
        let request = Request::builder()
            .method("POST")
            .uri("http://localhost/admin/files")
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let app = self.app.clone();
        tokio::spawn(async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status().as_u16();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice(&bytes).unwrap())
        })
    }

    /// 受け口のある直接渡しの行を作る。
    async fn direct(&self, desk: &mut Desk, size: usize) -> String {
        let asked = self.ask_direct("desk", size);
        let id = desk.expected().await;
        let (status, body) = asked.await.unwrap();
        assert_eq!(status, 200, "{body}");
        assert_eq!((&body["direct"], &body["id"]), (&json!(true), &json!(id)));
        id
    }

    async fn declare(&self, id: &str, size: usize, sha256: &str) -> (u16, Value) {
        let body = json!({"size": size, "sha256": sha256});
        let path = format!("/admin/files/{id}/complete");
        self.send("POST", &path, Body::from(body.to_string())).await
    }

    /// 返った id に chunk を送れて、Child に届くこと (Host 経由に倒れた行)。
    async fn upload_instead(&self, desk: &mut Desk, body: Value) {
        assert_eq!(body["direct"], false, "{body}");
        let id = body["id"].as_str().unwrap();
        let path = format!("/admin/files/{id}/content?offset=0");
        let (status, body) = self.send("PUT", &path, Body::from("payload")).await;
        assert_eq!(status, 200, "{body}");
        let (status, body) = self
            .call("POST", &format!("/admin/files/{id}/complete"))
            .await;
        assert_eq!(status, 200, "{body}");
        let put = desk.next(wire::PUT).await;
        desk.accept(&put).await;
        self.wait_state(id, "ready").await;
    }

    async fn delete(&self, id: &str) {
        let (status, body) = self.call("DELETE", &format!("/admin/files/{id}")).await;
        assert_eq!(status, 204, "{body}");
    }
}

#[tokio::test]
async fn a_direct_file_is_ready_only_after_the_child_takes_it() {
    // 直接渡しの行は Host に置かないので、Host の合計の上限に数えない。
    let world = world(FileLimits {
        max_total_bytes: 10,
        ..FileLimits::default()
    })
    .await;
    let mut desk = Desk::connect(&world, ADOPTS);
    let asked = world.ask_direct("desk", 7);
    let expect = desk.next(file_adopt::EXPECT).await;
    let id = expect.payload["id"].as_str().unwrap().to_owned();
    assert_eq!(
        expect.payload,
        json!({"id": id, "name": "a.zip", "size": 7})
    );
    desk.reply(&expect, file_adopt::EXPECT_RESULT, json!({"id": id}))
        .await;
    let (status, body) = asked.await.unwrap();
    assert_eq!((status, &body["direct"]), (200, &json!(true)), "{body}");
    // この行があっても Host の上限は空いていて、上限より大きい直接渡しも受ける。
    let (status, body) = world.create(7).await;
    assert_eq!(status, 200, "{body}");
    world.delete(body["id"].as_str().unwrap()).await;
    desk.removed(body["id"].as_str().unwrap()).await;
    let large = world.direct(&mut desk, 11).await;
    world.delete(&large).await;
    desk.removed(&large).await;

    // 中身は受けず、送り直しもできない。
    let path = format!("/admin/files/{id}/content?offset=0");
    let (status, body) = world.send("PUT", &path, Body::from("payload")).await;
    assert_eq!(status, 409, "{body}");
    let deliver = format!("/admin/files/{id}/deliver");
    assert_eq!(world.call("POST", &deliver).await.0, 409);
    let status = world.status(&id).await;
    assert_eq!(
        (&status["state"], &status["received"]),
        (&json!("receiving"), &json!(0))
    );

    let complete = format!("/admin/files/{id}/complete");
    assert_eq!(world.call("POST", &complete).await.0, 422);
    assert_eq!(world.declare(&id, 6, &sha()).await.0, 422);
    for bad in ["a".repeat(63), "A".repeat(64), "g".repeat(64)] {
        assert_eq!(world.declare(&id, 7, &bad).await.0, 422, "{bad}");
    }
    desk.quiet().await;

    let (status, body) = world.declare(&id, 7, &sha()).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({"sha256": sha(), "state": "delivering"}));
    let adopt = desk.next(file_adopt::ADOPT).await;
    assert_eq!(
        adopt.payload,
        json!({"id": id, "name": "a.zip", "size": 7, "sha256": sha()})
    );
    // Child が確かめるまで使えない。`complete` を繰り返しても二重には頼まない。
    let (status, body) = world.declare(&id, 7, &sha()).await;
    assert_eq!((status, &body["state"]), (200, &json!("delivering")));
    let row = world.row(&id).await;
    assert_eq!((row.state, row.direct), (FileState::Delivering, true));
    let copy = world
        .state
        .files
        .child_copy(&world.state.sessions, &row, "desk")
        .await;
    assert_eq!(copy, None);
    desk.quiet().await;

    desk.adopted(&adopt).await;
    let body = world.wait_state(&id, "ready").await;
    assert_eq!(body["delivery"], json!({"sent": 7, "failure": null}));
    assert!(!world.inbox.join(&id).exists());
    assert_eq!(world.call("POST", &deliver).await.0, 409);

    let conversation = key();
    let turn = world
        .answered(
            &mut desk,
            &conversation,
            json!({"model": "away", "files": [id]}),
        )
        .await;
    assert_eq!(turn["files"], json!([id]));
    let sessions = &world.state.sessions;
    let deleted = sessions
        .delete_session_with_files(&conversation)
        .await
        .unwrap();
    world.state.files.remove(sessions, &deleted.files).await;
    desk.removed(&id).await;
}

#[tokio::test]
async fn a_direct_request_that_cannot_be_used_receives_chunks_instead() {
    let world = world(FileLimits::default()).await;
    // 直接渡しを知らない Child には頼まない。
    let mut old = Desk::connect(&world, BOTH);
    let (status, body) = world.ask_direct("desk", 7).await.unwrap();
    assert_eq!(status, 200, "{body}");
    world.upload_instead(&mut old, body).await;
    // Host の place。
    let (status, body) = world.ask_direct("host", 7).await.unwrap();
    assert_eq!((status, &body["direct"]), (200, &json!(false)), "{body}");

    // 受け口を作れない: 作られていたかもしれない分を消して、別の行にする。
    let mut desk = Desk::connect(&world, ADOPTS);
    for reply in [
        (file_adopt::EXPECT_ERROR, "quota"),
        (file_adopt::EXPECT_RESULT, "wrong id"),
    ] {
        let asked = world.ask_direct("desk", 7);
        let expect = desk.next(file_adopt::EXPECT).await;
        let id = expect.payload["id"].as_str().unwrap().to_owned();
        let payload = json!({"id": "other", "reason": reply.1, "message": "No room."});
        desk.reply(&expect, reply.0, payload).await;
        desk.removed(&id).await;
        let (status, body) = asked.await.unwrap();
        assert_eq!(status, 200, "{body}");
        assert_ne!(body["id"], json!(id));
        let (status, _) = world.call("GET", &format!("/admin/files/{id}")).await;
        assert_eq!(status, 404);
        world.upload_instead(&mut desk, body).await;
    }

    // 受け口の応答を待つ間に切れる。
    let asked = world.ask_direct("desk", 7);
    desk.next(file_adopt::EXPECT).await;
    world.state.child_hub.disconnect("desk", &desk.registration);
    let (status, body) = asked.await.unwrap();
    assert_eq!((status, &body["direct"]), (200, &json!(false)), "{body}");

    // 応答が無い。
    world
        .state
        .files
        .set_reply_timeout(Duration::from_millis(100));
    let mut desk = Desk::connect(&world, ADOPTS);
    let asked = world.ask_direct("desk", 7);
    let id = desk.next(file_adopt::EXPECT).await.payload["id"].clone();
    desk.next(file_adopt::EXPECT_CANCEL).await;
    desk.removed(id.as_str().unwrap()).await;
    let (status, body) = asked.await.unwrap();
    assert_eq!((status, &body["direct"]), (200, &json!(false)), "{body}");
}

#[tokio::test]
async fn a_failed_adopt_removes_what_the_child_has_and_cannot_be_retried() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, ADOPTS);
    for (kind, payload, reason) in [
        (
            file_adopt::ADOPT_ERROR,
            json!({"reason": "sha256_mismatch", "message": "No."}),
            "sha256_mismatch",
        ),
        (
            file_adopt::ADOPT_RESULT,
            json!({"id": "other", "path": "/a"}),
            "other",
        ),
        (
            file_adopt::ADOPT_RESULT,
            json!({"id": "", "path": ""}),
            "other",
        ),
    ] {
        let id = world.direct(&mut desk, 7).await;
        assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
        let adopt = desk.next(file_adopt::ADOPT).await;
        desk.reply(&adopt, kind, payload).await;
        desk.removed(&id).await;
        assert_eq!(world.failure(&id).await, reason);
        let deliver = format!("/admin/files/{id}/deliver");
        assert_eq!(world.call("POST", &deliver).await.0, 409);
        world.delete(&id).await;
        desk.removed(&id).await;
    }

    // 処理に入った後の断りでは受け口も終わっているので、送り直さない。
    let id = world.direct(&mut desk, 7).await;
    assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
    let adopt = desk.next(file_adopt::ADOPT).await;
    let busy = json!({"reason": "busy", "message": "The file is still being copied."});
    desk.reply(&adopt, file_adopt::ADOPT_ERROR, busy).await;
    desk.removed(&id).await;
    assert_eq!(world.failure(&id).await, "busy");
    world.delete(&id).await;
    desk.removed(&id).await;

    // 処理に入る前の断りなら待つ。
    let id = world.direct(&mut desk, 7).await;
    assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
    let adopt = desk.next(file_adopt::ADOPT).await;
    let wait = json!({"reason": "unavailable", "message": "Wait."});
    desk.reply(&adopt, file_adopt::ADOPT_ERROR, wait).await;
    let adopt = desk.next(file_adopt::ADOPT).await;
    desk.adopted(&adopt).await;
    world.wait_state(&id, "ready").await;
}

/// Child は受け取り終えたのに、応答が届かない。
#[tokio::test]
async fn a_lost_adopt_answer_leaves_a_failed_row_that_cleans_up() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, ADOPTS);
    let id = world.direct(&mut desk, 7).await;
    assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
    desk.next(file_adopt::ADOPT).await;
    world.state.child_hub.disconnect("desk", &desk.registration);
    let body = world.wait_state(&id, "failed").await;
    assert_eq!(
        body["delivery"]["failure"],
        json!({"reason": "disconnected", "message": "desk disconnected. Retry when it is back."})
    );
    let mut desk = Desk::connect(&world, ADOPTS);
    world.delete(&id).await;
    desk.removed(&id).await;

    world
        .state
        .files
        .set_reply_timeout(Duration::from_millis(100));
    let id = world.direct(&mut desk, 7).await;
    assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
    desk.next(file_adopt::ADOPT).await;
    desk.next(file_adopt::ADOPT_CANCEL).await;
    desk.removed(&id).await;
    assert_eq!(world.failure(&id).await, "timeout");
}

#[tokio::test]
async fn a_direct_file_is_taken_only_by_the_computer_that_expected_it() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, ADOPTS);
    let id = world.direct(&mut desk, 7).await;
    let mut other = Desk::connect_as(&world, ADOPTS, OTHER);
    assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
    assert_eq!(world.failure(&id).await, "replaced");
    world.delete(&id).await;
    other.quiet().await;

    // 受け口の依頼は、確かめた接続にだけ送る。
    let _desk = Desk::connect(&world, ADOPTS);
    let link = world.state.child_hub.child_link("desk").unwrap();
    let mut other = Desk::connect_as(&world, ADOPTS, OTHER);
    let (files, sessions) = (&world.state.files, &world.state.sessions);
    let begun = files
        .begin_direct(sessions, ADMIN_OWNER, "a.zip", 7, &link)
        .await
        .unwrap();
    assert!(begun.is_none());
    other.quiet().await;

    // 確かめを待つ間に入れ替わる。
    let mut desk = Desk::connect(&world, ADOPTS);
    let id = world.direct(&mut desk, 7).await;
    assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
    desk.next(file_adopt::ADOPT).await;
    let mut other = Desk::connect_as(&world, ADOPTS, OTHER);
    assert_eq!(world.failure(&id).await, "disconnected");
    other.quiet().await;
}

#[tokio::test]
async fn deleting_a_direct_file_removes_the_childs_part_in_order() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, ADOPTS);
    // `complete` の前。
    let id = world.direct(&mut desk, 7).await;
    world.delete(&id).await;
    desk.removed(&id).await;

    // 確かめを待つ間は、同じ stream を取り消してから消す。
    let id = world.direct(&mut desk, 7).await;
    assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
    let adopt = desk.next(file_adopt::ADOPT).await;
    world.delete(&id).await;
    let cancel = desk.next(file_adopt::ADOPT_CANCEL).await;
    assert_eq!(cancel.stream, adopt.stream);
    desk.removed(&id).await;
    // 取り消しと行き違いの応答が来ても、何も起きない。
    desk.adopted(&adopt).await;
    desk.quiet().await;
}

#[tokio::test]
async fn an_abandoned_direct_row_expires_like_an_abandoned_upload() {
    let kept = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&kept, ADOPTS);
    let id = kept.direct(&mut desk, 7).await;
    kept.state.files.sweep(&kept.state.sessions).await;
    assert_eq!(kept.row(&id).await.state, FileState::Receiving);
    desk.quiet().await;

    let expired = world(FileLimits {
        unlinked: Duration::ZERO,
        ..FileLimits::default()
    })
    .await;
    let mut desk = Desk::connect(&expired, ADOPTS);
    let id = expired.direct(&mut desk, 7).await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    expired.state.files.sweep(&expired.state.sessions).await;
    desk.removed(&id).await;
    let (status, _) = expired.call("GET", &format!("/admin/files/{id}")).await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_restart_drops_a_waiting_direct_row_and_fails_an_asked_one() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, ADOPTS);
    let sessions = world.state.sessions.clone();
    // 前の実行: 受け口を作ったまま止まる行と、確かめを頼んだまま止まる行。
    let previous = Arc::new(FileInbox::new(world.inbox.clone(), FileLimits::default()));
    previous.connect(world.state.child_hub.clone(), world.state.work.clone());
    let mut ids = Vec::new();
    for _ in 0..2 {
        let (inbox, sessions) = (previous.clone(), sessions.clone());
        let link = world.state.child_hub.child_link("desk").unwrap();
        let begun = tokio::spawn(async move {
            inbox
                .begin_direct(&sessions, ADMIN_OWNER, "a.zip", 7, &link)
                .await
                .unwrap()
                .unwrap()
                .id
        });
        desk.expected().await;
        ids.push(begun.await.unwrap());
    }
    let (waiting, asked) = (&ids[0], &ids[1]);
    assert!(
        sessions
            .adopt_file(asked, &sha(), chrono::Utc::now())
            .await
            .unwrap()
    );
    drop(previous);

    world.state.files.sweep(&sessions).await;
    desk.removed(waiting).await;
    let (status, _) = world.call("GET", &format!("/admin/files/{waiting}")).await;
    assert_eq!(status, 404);
    let body = world.status(asked).await;
    assert_eq!(body["state"], "failed");
    assert_eq!(
        body["delivery"]["failure"],
        json!({"reason": "interrupted", "message": "The transfer to desk was interrupted. Attach it again."})
    );
    let deliver = format!("/admin/files/{asked}/deliver");
    assert_eq!(world.call("POST", &deliver).await.0, 409);
    world.delete(asked).await;
    desk.removed(asked).await;
}

#[tokio::test]
async fn a_waiting_update_or_receiving_turned_off_stops_an_adopt_before_it_is_asked() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, ADOPTS);
    let id = world.direct(&mut desk, 7).await;
    world.state.work.set_update_waiting(true);
    assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
    desk.removed(&id).await;
    assert_eq!(world.failure(&id).await, "restarting");
    world.state.work.set_update_waiting(false);

    // 受け取りを切った Child と、直接渡しを知らない版に戻った Child。
    for features in [&[wire::REMOVE_FEATURE][..], BOTH] {
        let mut desk = Desk::connect(&world, ADOPTS);
        let id = world.direct(&mut desk, 7).await;
        let mut changed = Desk::connect(&world, features);
        assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
        changed.removed(&id).await;
        assert_eq!(world.failure(&id).await, "unavailable");
    }

    // drain 中は、受け口を頼まない。
    let mut desk = Desk::connect(&world, ADOPTS);
    world.state.work.drain(true);
    let (status, _) = world.ask_direct("desk", 7).await.unwrap();
    assert_eq!(status, 503);
    desk.quiet().await;
}

#[tokio::test]
async fn a_restart_cancels_a_waiting_adopt() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, ADOPTS);
    for update_waiting in [false, true] {
        let id = world.direct(&mut desk, 7).await;
        assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
        let adopt = desk.next(file_adopt::ADOPT).await;
        if update_waiting {
            world.state.work.set_update_waiting(true);
        } else {
            world.state.work.drain(true);
        }
        let cancel = desk.next(file_adopt::ADOPT_CANCEL).await;
        assert_eq!(cancel.stream, adopt.stream);
        desk.removed(&id).await;
        assert_eq!(world.failure(&id).await, "restarting");
        // 再起動を待たせない。
        for _ in 0..500 {
            if world.state.work.count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(world.state.work.count(), 0);
        world.state.work.drain(false);
        world.state.work.set_update_waiting(false);
    }
}

impl Desk {
    /// chunk を `times` 回、`reason` で断る。
    async fn refuse_times(&mut self, reason: &str, times: usize) {
        for _ in 0..times {
            let put = self.next(wire::PUT).await;
            self.refuse(&put, reason).await;
        }
    }
}

#[tokio::test]
async fn the_first_chunk_waits_for_a_slot_longer_than_other_refusals() {
    let world = world(FileLimits::default()).await;
    world
        .state
        .files
        .set_busy_waits(Duration::from_millis(1), Duration::from_secs(60));
    let mut desk = Desk::connect(&world, BOTH);
    // 回数の上限 (120) を超えても、最初の chunk の `busy` は待つ。
    let id = world.upload(b"payload".to_vec()).await;
    desk.refuse_times("busy", 130).await;
    let put = desk.next(wire::PUT).await;
    desk.accept(&put).await;
    world.wait_state(&id, "ready").await;

    // 最初の chunk の `unavailable` と、途中の chunk の `busy` は回数のまま。
    let id = world.upload(b"payload".to_vec()).await;
    desk.refuse_times("unavailable", 121).await;
    desk.removed(&id).await;
    assert_eq!(world.failure(&id).await, "unavailable");
    let id = world.upload(vec![1; wire::CHUNK_BYTES + 1]).await;
    let put = desk.next(wire::PUT).await;
    desk.accept(&put).await;
    desk.refuse_times("busy", 121).await;
    desk.removed(&id).await;
    assert_eq!(world.failure(&id).await, "busy");

    // 待つ間も、再起動と削除でやめる。
    let id = world.upload(b"payload".to_vec()).await;
    desk.refuse_times("busy", 1).await;
    let put = desk.next(wire::PUT).await;
    world.state.work.set_update_waiting(true);
    desk.refuse(&put, "busy").await;
    desk.removed(&id).await;
    assert_eq!(world.failure(&id).await, "restarting");
    world.state.work.set_update_waiting(false);

    let id = world.upload(b"payload".to_vec()).await;
    let put = desk.next(wire::PUT).await;
    world.delete(&id).await;
    desk.refuse(&put, "busy").await;
    desk.removed(&id).await;
    desk.quiet().await;
}

#[tokio::test]
async fn the_wait_for_a_slot_ends() {
    let world = world(FileLimits::default()).await;
    world
        .state
        .files
        .set_busy_waits(Duration::from_millis(1), Duration::from_millis(50));
    let mut desk = Desk::connect(&world, BOTH);
    let id = world.upload(b"payload".to_vec()).await;
    let mut frame = desk.receive().await;
    // 上限が無くても、試験は終わる。
    for _ in 0..1000 {
        if frame.kind != wire::PUT {
            break;
        }
        desk.refuse(&frame, "busy").await;
        frame = desk.receive().await;
    }
    assert_eq!(frame.kind, wire::REMOVE);
    desk.reply(&frame, wire::REMOVE_RESULT, json!({"id": id}))
        .await;
    assert_eq!(world.failure(&id).await, "busy");
}

#[tokio::test]
async fn a_path_that_is_not_the_published_file_is_refused() {
    let world = world(FileLimits::default()).await;
    let mut desk = Desk::connect(&world, ADOPTS);
    let bad = |id: &str| {
        [
            "/etc/passwd".to_owned(),
            format!("/received/{id}/other.zip"),
            format!("/received/{id}/a.zip\n/etc/passwd/{id}/a.zip"),
            format!("/{}/{id}/a.zip", "d".repeat(4096)),
        ]
    };
    for case in 0..4 {
        // 分割送信。
        let id = world.upload(b"payload".to_vec()).await;
        let put = desk.next(wire::PUT).await;
        let result = json!({"id": id, "received": 7, "path": bad(&id)[case]});
        desk.reply(&put, wire::PUT_RESULT, result).await;
        desk.removed(&id).await;
        assert_eq!(world.failure(&id).await, "other", "{case}");
        // 直接渡し。
        let id = world.direct(&mut desk, 7).await;
        assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
        let adopt = desk.next(file_adopt::ADOPT).await;
        let result = json!({"id": id, "path": bad(&id)[case]});
        desk.reply(&adopt, file_adopt::ADOPT_RESULT, result).await;
        desk.removed(&id).await;
        assert_eq!(world.failure(&id).await, "other", "{case}");
    }
    // Windows の Child の区切り。
    let id = world.direct(&mut desk, 7).await;
    assert_eq!(world.declare(&id, 7, &sha()).await.0, 200);
    let adopt = desk.next(file_adopt::ADOPT).await;
    let path = format!(r"C:\Users\u\kotoyose-files\{id}\a.zip");
    let result = json!({"id": id, "path": path});
    desk.reply(&adopt, file_adopt::ADOPT_RESULT, result).await;
    world.wait_state(&id, "ready").await;
    assert_eq!(world.row(&id).await.path.as_deref(), Some(path.as_str()));
}
