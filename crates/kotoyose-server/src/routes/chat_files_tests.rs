//! 添付を turn に組み込む経路。偽の driver で、判定・本文のブロック・キュー・分岐・委譲の子を通す。
//! 置き場は試験ごとの一時フォルダ。KOTOYOSE_TEST_DATABASE_URL (使い捨て DB) があれば PostgreSQL で動く。
use super::*;
use crate::{
    AdminAuthConfig, build_router,
    files::{FileInbox, FileLimits},
    routes::chat_turn::{DelegatedFrom, TurnOrigin, TurnStart, start_turn},
};
use async_trait::async_trait;
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use kotoyose_domain::TurnEvent;
use kotoyose_runtime::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;
use tower::ServiceExt;

const YAML: &str = "
version: 2
connections:
  safe: {driver: claude, provider: p-safe, auth: {kind: api_key, env: PATH}}
  shared: {driver: claude, provider: p-shared, data_policy: training_allowed, auth: {kind: api_key, env: PATH}}
  sub: {driver: claude, provider: p-sub, data_policy: training_allowed, auth: {kind: subscription}}
  plain: {driver: openai, provider: p-plain, auth: {kind: local_llm, base_url: 'http://localhost:9'}}
places:
  host: {on: host}
pools:
  mixed:
    candidates:
      - {model: p-safe/m}
      - {model: p-shared/m}
models:
  p-safe/m: {connections: [safe]}
  p-shared/m: {connections: [shared]}
aliases:
  reader: {connection: safe, model: m, allow_cwd_override: true, cwd_allowed_roots: ['/tmp']}
  sharer: {connection: shared, model: m, allow_cwd_override: true, cwd_allowed_roots: ['/tmp']}
  subscriber: {connection: sub, model: m, allow_cwd_override: true, cwd_allowed_roots: ['/tmp']}
  plain: {connection: plain, model: m}
  lead: {compose: {model: mixed, place: host}}
clients:
  caller: {aliases: ['*'], places: [local], max_surface: read}
";

/// 見た入力を残す偽の driver。`gate` で始まる文は、開けるまで終わらない。
#[derive(Default)]
struct Script {
    seen: Mutex<Vec<TurnRequest>>,
    gate: Arc<Notify>,
}

#[async_trait]
impl AgentDriver for Script {
    async fn run_turn(&self, request: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let text = last_text(&request);
        // まとめ送りの文は添付のブロックで始まるので、末尾の `gate` でも待つ。
        let held = text.starts_with("gate") || text.ends_with("\n\ngate");
        let fail = text.contains("please fail");
        self.seen.lock().unwrap().push(request);
        if fail {
            return Err(RuntimeError::AuthenticationFailed);
        }
        let gate = self.gate.clone();
        Ok(Box::pin(async_stream::stream! {
            if held {
                gate.notified().await;
            }
            yield TurnEvent::TextDelta { text: "ok".into(), block: None };
            yield TurnEvent::Done { runtime_session_id: None, finish_reason: "stop".into() };
        }))
    }
}

fn last_text(request: &TurnRequest) -> String {
    match &request.messages.last().expect("a message").content {
        MessageContent::Text(text) => text.clone(),
        MessageContent::Parts(parts) => format!("{parts:?}"),
    }
}

/// 受け取り終えたフォルダは書き込めないので、消す前に戻す。
struct Tmp(tempfile::TempDir);

impl Drop for Tmp {
    fn drop(&mut self) {
        unlock(self.0.path());
    }
}

/// `path` とその下のフォルダを書き込めるようにする。symlink は辿らない。
fn unlock(path: &std::path::Path) {
    #[cfg(not(unix))]
    let _ = path;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
            return;
        }
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            unlock(&entry.path());
        }
    }
}

struct World {
    _tmp: Tmp,
    inbox: PathBuf,
    /// 同意した turn が共有するフォルダ (`/tmp` の下)。
    folder: String,
    state: Arc<AppState>,
    script: Arc<Script>,
    app: Router,
}

async fn world() -> World {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let inbox = base.join("inbox");
    let folder = base.join("work");
    std::fs::create_dir(&folder).unwrap();
    let pool = match std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        Ok(url) => {
            let pool = sqlx::PgPool::connect(&url).await.unwrap();
            kotoyose_storage::init_schema(&pool).await.unwrap();
            StoragePool::from(pool)
        }
        Err(_) => StoragePool::memory(),
    };
    let script = Arc::new(Script::default());
    let drivers: HashMap<String, Arc<dyn AgentDriver>> = ["safe", "shared", "sub", "plain"]
        .into_iter()
        .map(|name| (name.to_owned(), script.clone() as Arc<dyn AgentDriver>))
        .collect();
    let mut state = AppState::with_drivers(
        ConfigV2::from_yaml_str(YAML).unwrap(),
        None,
        pool,
        AdminAuthConfig::new("admin", None),
        None,
        drivers,
    );
    let exclusive = Arc::get_mut(&mut state).unwrap();
    exclusive.files = Arc::new(FileInbox::new(inbox.clone(), FileLimits::default()));
    exclusive.claude_sessions_dir = base.join("claude");
    crate::queue::install_release_hook(&state);
    let app = build_router(state.clone());
    World {
        folder: folder.to_str().unwrap().to_owned(),
        inbox,
        _tmp: Tmp(tmp),
        state,
        script,
        app,
    }
}

fn key() -> String {
    format!("files-{}", uuid::Uuid::new_v4())
}

impl World {
    /// 受け取り口を通して 1 ファイル置き、id を返す。
    async fn upload(&self, name: &str) -> String {
        self.upload_to(&self.state.files, name).await
    }

    /// `inbox` の置き場に、同じ台帳で 1 ファイル置く。
    async fn upload_to(&self, inbox: &FileInbox, name: &str) -> String {
        let bytes = bytes::Bytes::from_static(b"payload");
        let started = inbox
            .begin(
                &self.state.sessions,
                ADMIN_OWNER,
                name,
                bytes.len() as u64,
                ("host", ""),
            )
            .await
            .unwrap();
        let slot = inbox.reserve(ADMIN_OWNER, &started.id).unwrap();
        inbox
            .append(
                &self.state.sessions,
                ADMIN_OWNER,
                &started.id,
                slot,
                0,
                bytes,
            )
            .await
            .unwrap();
        inbox
            .complete(&self.state.sessions, ADMIN_OWNER, &started.id)
            .await
            .unwrap();
        started.id
    }

    /// この Host の置き場の id (目印の中身)。
    fn inbox_id(&self) -> String {
        let text = std::fs::read_to_string(self.inbox.join(".inbox-id")).unwrap();
        let text = text.trim_end();
        text.strip_prefix("memory:").unwrap_or(text).to_owned()
    }

    async fn record(&self, id: &str) -> Option<FileRecord> {
        self.state.sessions.get_file(ADMIN_OWNER, id).await.unwrap()
    }

    fn dir(&self, id: &str) -> PathBuf {
        self.inbox.join(id)
    }

    /// 受け取り終えた実体を、台帳に知らせずに消す。
    fn lose(&self, id: &str) {
        unlock(&self.dir(id));
        std::fs::remove_dir_all(self.dir(id)).unwrap();
    }

    fn requests(&self) -> Vec<TurnRequest> {
        self.script.seen.lock().unwrap().clone()
    }

    fn last_request(&self) -> TurnRequest {
        self.requests().pop().expect("the driver ran")
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("http://localhost{path}"))
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// Console の送信。`extra` を本文の最上位へ足す。終わりまで待つ。
    async fn chat(&self, key: &str, model: &str, extra: Value) -> (u16, Value) {
        let mut body = json!({
            "model": model,
            "stream": false,
            "messages": [{"role": "user", "content": "look"}],
        });
        for (name, value) in extra.as_object().expect("object") {
            body[name] = value.clone();
        }
        let request = Request::builder()
            .method("POST")
            .uri("http://localhost/admin/chat/completions")
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1")
            .header("x-conversation-key", key)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        self.settled(key).await;
        (status, body)
    }

    /// 会話の予約が解けるまで待つ。
    async fn settled(&self, key: &str) {
        until(|| !self.state.turns.is_reserved(ADMIN_OWNER, key)).await;
    }

    /// 溜まった分が保留で戻り、会話の予約が解けるまで待つ。取り出してから戻すまでの間、キューは空に見える。
    async fn held(&self, key: &str) -> kotoyose_storage::QueueSnapshot {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let snapshot = self.state.sessions.queue_snapshot(key).await.unwrap();
                if snapshot.hold.is_some()
                    && !snapshot.items.is_empty()
                    && !self.state.turns.is_reserved(ADMIN_OWNER, key)
                {
                    return snapshot;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the queue was held")
    }

    async fn linked(&self, key: &str) -> Vec<String> {
        let files = self.state.sessions.conversation_files(key).await.unwrap();
        files.into_iter().map(|file| file.id).collect()
    }

    async fn save_folder(&self, key: &str, cwd: &str) {
        self.state
            .sessions
            .patch_session_settings(
                key,
                &kotoyose_storage::SessionSettingsPatch {
                    cwd: Some(Some(cwd.to_owned())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    /// `gate` の turn を始め、driver が受け取るまで待つ。
    async fn hold_turn(&self, key: &str) {
        let seen = self.requests().len();
        let body = serde_json::from_value(json!({
            "model": "reader", "stream": true,
            "messages": [{"role": "user", "content": "gate"}],
        }))
        .unwrap();
        start_turn(self.state.clone(), start(key, body, TurnOrigin::Direct))
            .await
            .unwrap();
        until(|| self.requests().len() > seen).await;
    }
}

fn start(key: &str, body: ChatCompletionRequest, origin: TurnOrigin) -> TurnStart {
    TurnStart {
        policy: None,
        owner: ADMIN_OWNER.into(),
        conversation_key: key.into(),
        body,
        approvals: false,
        origin,
        default_timeout_seconds: None,
    }
}

async fn until(mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the condition became true");
}

fn consent() -> Value {
    json!({"allow_training_workspace": true})
}

#[tokio::test]
async fn a_send_puts_the_block_first_links_the_file_and_shows_its_folder() {
    let world = world().await;
    let (first, second) = (world.upload("a b.zip").await, world.upload("c.mp3").await);
    let key = key();
    let (status, body) = world
        .chat(&key, "reader", json!({"files": [first, second, first]}))
        .await;
    assert_eq!(status, 200, "{body}");
    let request = world.last_request();
    let text = last_text(&request);
    let path = world.dir(&first).join("a b.zip");
    assert!(
        text.starts_with(&format!(
            "<attached_file name=\"a b.zip\">\nThis file was saved on the machine that runs this turn. Its contents are not included here; read it from disk.\nid: {first}\npath: {}\nmachine: host\nsize: 7 bytes\nsha256: ",
            path.display()
        )),
        "{text}"
    );
    assert!(text.ends_with("</attached_file>\n\nlook"), "{text}");
    // 重複した id は 1 つにまとめる。
    assert_eq!(text.matches("<attached_file").count(), 2, "{text}");
    assert_eq!(request.file_dirs.root, world.inbox);
    assert_eq!(
        request.file_dirs.dirs,
        [world.dir(&first), world.dir(&second)]
    );
    let mut linked = world.linked(&key).await;
    linked.sort();
    let mut expected = [first.clone(), second.clone()];
    expected.sort();
    assert_eq!(linked, expected);
    // 本文はそのまま残る (履歴・札・タイトル)。
    let rows = world
        .state
        .sessions
        .session_history(&key, None, None, &[Some(ADMIN_OWNER)])
        .await
        .unwrap();
    assert!(rows[0].prompt.contains(&first), "{}", rows[0].prompt);
}

#[tokio::test]
async fn every_candidate_must_be_able_to_read_the_files() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let cwd = world.folder.clone();
    let shared = |extra: Value| {
        let mut body = json!({"files": [file], "cwd": cwd});
        for (name, value) in extra.as_object().unwrap() {
            body[name] = value.clone();
        }
        body
    };
    let refused = [
        ("plain", json!({"files": [file]}), FileRefusal::NoFileTools),
        (
            "sharer",
            json!({"files": [file]}),
            FileRefusal::ConsentNeeded,
        ),
        (
            "subscriber",
            shared(json!({"selection": consent()})),
            FileRefusal::ConsentUnavailable,
        ),
        // combo は、1 つでも通らない候補があれば断る。
        ("lead", json!({"files": [file]}), FileRefusal::ConsentNeeded),
    ];
    for (model, extra, reason) in refused {
        let (status, body) = world.chat(&key(), model, extra).await;
        assert_eq!(status, 422, "{model}: {body}");
        assert!(
            body.to_string().contains(reason.message()),
            "{model}: {body}"
        );
    }
    assert!(world.requests().is_empty());

    // 同意した turn はフォルダと cwd を受け取り、隔離で動く。
    let conversation = key();
    let (status, body) = world
        .chat(
            &conversation,
            "sharer",
            shared(json!({"selection": consent()})),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let request = world.last_request();
    assert!(request.isolated);
    assert_eq!(request.file_dirs.dirs, [world.dir(&file)]);
    if cfg!(target_os = "linux") {
        let system = request.system_prompt.expect("environment");
        assert!(
            system.contains(&format!(
                "- Attached files (read-only): {}",
                world.dir(&file).display()
            )),
            "{system}"
        );
        assert!(system.contains("start_command"), "{system}");
    }
    // 同意の無い次の turn には、同じ会話でもフォルダを見せない。
    let (status, body) = world.chat(&conversation, "sharer", json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert!(world.last_request().file_dirs.dirs.is_empty());
    // 読める接続へ替えれば、結び付いたファイルが見える。
    let (status, _) = world.chat(&conversation, "reader", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(world.last_request().file_dirs.dirs, [world.dir(&file)]);
}

#[tokio::test]
async fn unusable_files_are_refused_and_no_path_reaches_the_agent() {
    let world = world().await;
    let gone = world.upload("a.zip").await;
    world.lose(&gone);
    let many: Vec<String> = (0..11).map(|_| uuid::Uuid::new_v4().to_string()).collect();
    let started = world
        .state
        .files
        .begin(&world.state.sessions, ADMIN_OWNER, "half", 3, ("host", ""))
        .await
        .unwrap();
    for (files, expected) in [
        (json!([gone]), FileProblem::Gone),
        (json!([uuid::Uuid::new_v4().to_string()]), FileProblem::Gone),
        (json!([started.id]), FileProblem::NotReady),
        (json!(many), FileProblem::TooMany),
        (json!(["../x"]), FileProblem::Invalid),
        (json!("a"), FileProblem::Invalid),
    ] {
        let (status, body) = world.chat(&key(), "reader", json!({"files": files})).await;
        assert_eq!(status, 422, "{expected:?}: {body}");
        assert!(body.to_string().contains(expected.message()), "{body}");
    }
    assert!(world.requests().is_empty());

    // 会話に結び付いた後で実体が消えたら、次の turn には見せない。
    let file = world.upload("b.zip").await;
    let key = key();
    world.chat(&key, "reader", json!({"files": [file]})).await;
    world.lose(&file);
    world.chat(&key, "reader", json!({})).await;
    assert_eq!(world.last_request().file_dirs, Default::default());
}

#[tokio::test]
async fn the_client_api_ignores_files_and_sees_no_folders() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let key = key();
    world.chat(&key, "reader", json!({"files": [file]})).await;
    // 同じ会話キーを指定した API キーの turn にも、管理者の添付は見せない。
    let (_, token) = world
        .state
        .api_keys
        // 使い回す DB でも重ならない名前にする。
        .create(&key, Some("caller"))
        .await
        .unwrap();
    let request = Request::builder()
        .method("POST")
        .uri("http://localhost/v1/chat/completions")
        .header("authorization", format!("Bearer {token}"))
        .header("x-conversation-key", &key)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"model": "reader", "files": [file],
                   "messages": [{"role": "user", "content": "hi"}]})
            .to_string(),
        ))
        .unwrap();
    let response = world.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);
    response.into_body().collect().await.unwrap();
    let seen = world.last_request();
    assert!(!last_text(&seen).contains("<attached_file"));
    assert_eq!(seen.file_dirs, Default::default());
}

#[tokio::test]
async fn a_delegated_child_reads_the_parents_files_only_without_training() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let parent = key();
    world
        .chat(&parent, "reader", json!({"files": [file]}))
        .await;
    for (model, visible) in [("reader", true), ("sharer", false)] {
        let child = key();
        let body = serde_json::from_value(json!({
            "model": model, "stream": true,
            // 委譲の依頼が同意を持っていても、ファイルには効かない。
            "selection": consent(),
            "cwd": world.folder,
            "messages": [{"role": "user", "content": "work on it"}],
        }))
        .unwrap();
        let origin = TurnOrigin::Delegated(DelegatedFrom {
            parent_conversation_key: parent.clone(),
            parent_turn_id: "turn".into(),
            parent_alias: "reader".into(),
            task_id: "task".into(),
            mode: "delegate",
            scope: "conversation",
            advice: None,
        });
        let seen = world.requests().len();
        start_turn(world.state.clone(), start(&child, body, origin))
            .await
            .unwrap();
        until(|| world.requests().len() > seen).await;
        world.settled(&child).await;
        let expected: Vec<PathBuf> = visible.then(|| world.dir(&file)).into_iter().collect();
        assert_eq!(world.last_request().file_dirs.dirs, expected, "{model}");
        // 子の会話には結び付けない (親の会話を消せば、ファイルも消える)。
        assert!(world.linked(&child).await.is_empty());
    }
}

#[tokio::test]
async fn continuing_and_forking_copy_the_links() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let source = key();
    world
        .chat(&source, "reader", json!({"files": [file]}))
        .await;
    let (status, body) = world
        .call(
            "POST",
            "/admin/sessions/continue",
            json!({"source_conversation_key": source, "model": "reader", "message": "go on"}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let continued = body["conversation_key"].as_str().unwrap().to_owned();
    assert_eq!(world.linked(&continued).await, std::slice::from_ref(&file));
    assert_eq!(world.last_request().file_dirs.dirs, [world.dir(&file)]);

    for extra in [
        json!({"rewind": {"source_session": source}}),
        json!({"handoff": {"source_session": source}}),
    ] {
        let forked = key();
        let (status, body) = world.chat(&forked, "reader", extra.clone()).await;
        assert_eq!(status, 200, "{extra}: {body}");
        assert_eq!(
            world.linked(&forked).await,
            std::slice::from_ref(&file),
            "{extra}"
        );
        assert_eq!(world.last_request().file_dirs.dirs, [world.dir(&file)]);
    }
}

fn queued(files: &[&str], extra: Value) -> Value {
    let mut settings = json!({"model": "reader", "approvals": false});
    for (name, value) in extra.as_object().expect("object") {
        settings[name] = value.clone();
    }
    json!({"content": "", "settings": settings, "files": files})
}

#[tokio::test]
async fn a_queued_file_is_judged_when_queued_and_sent_with_its_block() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let key = key();
    world.hold_turn(&key).await;
    let path = format!("/admin/chat/queue/{key}");

    // 読めないモデルと、同意が保存値に合わない項目は積ませない。結び付きも残さない。
    for (settings, reason) in [
        (json!({"model": "plain"}), FileRefusal::NoFileTools),
        (
            json!({"model": "sharer", "cwd": "/elsewhere", "selection": consent()}),
            FileRefusal::ConsentNeeded,
        ),
    ] {
        let (status, body) = world.call("POST", &path, queued(&[&file], settings)).await;
        assert_eq!(status, 422, "{body}");
        assert!(body.to_string().contains(reason.message()), "{body}");
    }
    assert!(world.linked(&key).await.is_empty());

    // 本文が空でもファイルだけで積める。
    let (status, body) = world.call("POST", &path, queued(&[&file], json!({}))).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["item"]["attachments"], 1);
    assert_eq!(body["item"]["text"], "");
    assert_eq!(body["item"]["settings"]["files"], json!([file]));
    assert_eq!(world.linked(&key).await, std::slice::from_ref(&file));
    // 本文の編集は添付を残し、設定の差し替えは確かめ直して id を引き継ぐ。
    let item = format!("{path}/{}", body["item"]["id"]);
    let (status, body) = world
        .call("PATCH", &item, json!({"text": "unzip it"}))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["item"]["attachments"], 1);
    let (status, body) = world
        .call(
            "PATCH",
            &item,
            json!({"settings": {"model": "plain", "approvals": false}}),
        )
        .await;
    assert_eq!(status, 422, "{body}");
    assert!(
        body.to_string()
            .contains(FileRefusal::NoFileTools.message()),
        "{body}"
    );
    let (status, body) = world
        .call(
            "PATCH",
            &item,
            json!({"settings": {"model": "reader", "approvals": false}}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["item"]["settings"]["files"], json!([file]));

    let seen = world.requests().len();
    world.script.gate.notify_one();
    until(|| world.requests().len() > seen).await;
    world.settled(&key).await;
    let request = world.last_request();
    let text = last_text(&request);
    assert_eq!(text.matches("<attached_file").count(), 1, "{text}");
    assert!(text.ends_with("</attached_file>\n\nunzip it"), "{text}");
    assert_eq!(request.file_dirs.dirs, [world.dir(&file)]);
}

#[tokio::test]
async fn a_queued_file_that_disappeared_is_held_with_the_reason() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let key = key();
    world.hold_turn(&key).await;
    let path = format!("/admin/chat/queue/{key}");
    let (status, body) = world.call("POST", &path, queued(&[&file], json!({}))).await;
    assert_eq!(status, 201, "{body}");
    world.lose(&file);

    let seen = world.requests().len();
    world.script.gate.notify_one();
    world.settled(&key).await;
    let snapshot = world.held(&key).await;
    assert_eq!(snapshot.hold.expect("held").reason, "start_failed");
    assert_eq!(snapshot.items.len(), 1);
    assert_eq!(world.requests().len(), seen, "no turn was started");
    let (status, body) = world
        .call("POST", &format!("{path}/send-now"), json!({}))
        .await;
    assert_eq!(status, 409, "{body}");
    assert!(
        body.to_string().contains(FileProblem::Gone.message()),
        "{body}"
    );
}

#[tokio::test]
async fn a_queued_consent_is_checked_again_against_the_folder_at_send_time() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let key = key();
    world.hold_turn(&key).await;
    world.save_folder(&key, &world.folder).await;
    let path = format!("/admin/chat/queue/{key}");
    let settings = json!({"model": "sharer", "cwd": world.folder, "selection": consent()});
    let (status, body) = world.call("POST", &path, queued(&[&file], settings)).await;
    assert_eq!(status, 201, "{body}");
    // 積んだ後でフォルダを替えると、同意は付かない。
    world.save_folder(&key, "/tmp").await;

    let seen = world.requests().len();
    world.script.gate.notify_one();
    world.held(&key).await;
    let (status, body) = world
        .call("POST", &format!("{path}/send-now"), json!({}))
        .await;
    assert_eq!(status, 409, "{body}");
    assert!(
        body.to_string()
            .contains(FileRefusal::ConsentNeeded.message()),
        "{body}"
    );
    assert_eq!(world.requests().len(), seen, "no turn was started");

    // 同意した場所へ戻せば、その folder で送れる。
    world.save_folder(&key, &world.folder).await;
    let (status, body) = world
        .call("POST", &format!("{path}/send-now"), json!({}))
        .await;
    assert_eq!(status, 200, "{body}");
    until(|| world.requests().len() > seen).await;
    let request = world.last_request();
    assert_eq!(request.cwd.as_deref(), Some(world.folder.as_str()));
    assert_eq!(request.file_dirs.dirs, [world.dir(&file)]);
    world.settled(&key).await;
}

/// 削除や掃除と重なって消えたファイルは、結び付ける時点で断る。
#[tokio::test]
async fn a_file_removed_after_the_check_is_refused_when_linking() {
    let world = world().await;
    let attached = |id: &str| {
        let (world, id) = (&world, id.to_owned());
        async move {
            let record = world
                .state
                .sessions
                .get_file(ADMIN_OWNER, &id)
                .await
                .unwrap()
                .unwrap();
            let path = world
                .state
                .files
                .usable(&world.state.sessions, &record)
                .await
                .unwrap();
            Attached { record, path }
        }
    };
    let row_gone = attached(&world.upload("a.zip").await).await;
    world
        .state
        .sessions
        .delete_file(ADMIN_OWNER, &row_gone.record.id, &world.inbox_id())
        .await
        .unwrap();
    let disk_gone = attached(&world.upload("b.zip").await).await;
    world.lose(&disk_gone.record.id);
    for file in [row_gone, disk_gone] {
        let error = link(&world.state, &key(), &[file], &Links::default())
            .await
            .unwrap_err();
        assert_eq!(error.detail, FileProblem::Gone.message());
    }
}

/// 同じ台帳を使う別の置き場の行は、この Host では実体が無いのと同じに扱う。
#[tokio::test]
async fn files_in_another_inbox_are_treated_as_missing() {
    let world = world().await;
    let folder = world.inbox.with_file_name("other-inbox");
    let other = FileInbox::new(
        folder.clone(),
        FileLimits {
            retention: Duration::ZERO,
            ..FileLimits::default()
        },
    );
    let file = world.upload_to(&other, "a.zip").await;
    let disk = folder.join(&file).join("a.zip");
    assert!(disk.exists());

    let (status, body) = world.chat(&key(), "reader", json!({"files": [file]})).await;
    assert_eq!(status, 422, "{body}");
    assert!(
        body.to_string().contains(FileProblem::Gone.message()),
        "{body}"
    );
    for method in ["GET", "DELETE"] {
        let (status, body) = world
            .call(method, &format!("/admin/files/{file}"), json!({}))
            .await;
        assert_eq!(status, 404, "{method}: {body}");
    }
    // 相手の置き場を開き直さなくても使える、結び付ける直前の組 (別の Host で調べたもの)。
    let record = world.record(&file).await.expect("the row stays");
    let path = other.usable(&world.state.sessions, &record).await.unwrap();
    assert!(
        world
            .state
            .files
            .usable(&world.state.sessions, &record)
            .await
            .is_none()
    );
    // `link` は確かめる前に結び付けるので、後で消す会話に使う。
    let linking = key();
    let error = link(
        &world.state,
        &linking,
        &[Attached { record, path }],
        &Links::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.detail, FileProblem::Gone.message());

    let queue_key = key();
    world.hold_turn(&queue_key).await;
    let (status, body) = world
        .call(
            "POST",
            &format!("/admin/chat/queue/{queue_key}"),
            queued(&[&file], json!({})),
        )
        .await;
    assert_eq!(status, 422, "{body}");
    world.script.gate.notify_one();
    world.settled(&queue_key).await;

    // 会話に結び付いていても見せない。分岐で結び付きは写るが、フォルダは見せない。
    let source = key();
    let (status, _) = world.chat(&source, "reader", json!({})).await;
    assert_eq!(status, 200);
    world.link_sent(&source, &file).await;
    let (status, _) = world.chat(&source, "reader", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(world.last_request().file_dirs, Default::default());
    let forked = key();
    let (status, body) = world
        .chat(
            &forked,
            "reader",
            json!({"rewind": {"source_session": source}}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(world.linked(&forked).await, std::slice::from_ref(&file));
    assert_eq!(world.last_request().file_dirs, Default::default());

    // この Host で会話を消すと行は消えるが、実体は持ち主の掃除が消す。
    for conversation in [&linking, &source, &forked] {
        let (status, body) = world
            .call(
                "DELETE",
                &format!("/admin/sessions/{conversation}"),
                json!({}),
            )
            .await;
        assert_eq!(status, 204, "{body}");
    }
    assert!(world.record(&file).await.is_none());
    world.state.files.sweep(&world.state.sessions).await;
    assert!(disk.exists(), "only the owner removes it");
    tokio::time::sleep(Duration::from_millis(20)).await;
    other.sweep(&world.state.sessions).await;
    assert!(!folder.join(&file).exists());
}

/// 会話の削除は、実体を消すのを待つ間に接続が切れても最後まで進む。
#[tokio::test]
async fn a_dropped_conversation_delete_still_cleans_up() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let key = key();
    let (status, _) = world.chat(&key, "reader", json!({"files": [file]})).await;
    assert_eq!(status, 200);
    let session_dir = world
        .state
        .claude_sessions_dir
        .join(&hex::encode(<sha2::Sha256 as sha2::Digest>::digest(key.as_bytes()))[..32]);
    std::fs::create_dir_all(&session_dir).unwrap();

    let held = world.state.files.hold().await;
    let path = format!("/admin/sessions/{key}");
    let dropped = tokio::time::timeout(
        Duration::from_millis(300),
        world.call("DELETE", &path, json!({})),
    )
    .await;
    assert!(dropped.is_err(), "the delete waits for the inbox");
    // 行は消えていて、後片付けは予約を持ったまま待っている。
    assert!(world.record(&file).await.is_none());
    assert!(world.state.turns.is_reserved(ADMIN_OWNER, &key));
    assert!(world.dir(&file).exists());
    assert!(session_dir.exists());
    drop(held);
    world.settled(&key).await;
    assert!(!world.dir(&file).exists());
    assert!(!session_dir.exists());
}

/// 取り出すとキューによる保護が外れるので、期限の古い添付は先に使ったことにする。
#[tokio::test]
async fn taking_the_queue_refreshes_its_files_first() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let key = key();
    world.hold_turn(&key).await;
    let (status, body) = world
        .call(
            "POST",
            &format!("/admin/chat/queue/{key}"),
            queued(&[&file], json!({})),
        )
        .await;
    assert_eq!(status, 201, "{body}");
    let long_ago = chrono::Utc::now() - chrono::Duration::days(30);
    world
        .state
        .sessions
        .touch_files(std::slice::from_ref(&file), long_ago)
        .await
        .unwrap();
    // 送れずに戻る場合でも、取り出す前に期限を延ばしている。
    world.lose(&file);
    world.script.gate.notify_one();
    world.settled(&key).await;
    world.held(&key).await;
    let record = world.record(&file).await.unwrap();
    assert!(
        record.last_used_at > chrono::Utc::now() - chrono::Duration::minutes(5),
        "{}",
        record.last_used_at
    );
}

#[tokio::test]
async fn an_idle_conversation_answers_idle_before_judging_files() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let (status, body) = world
        .call(
            "POST",
            &format!("/admin/chat/queue/{}", key()),
            queued(&[&file], json!({"model": "plain"})),
        )
        .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "idle");
}

#[test]
fn files_go_in_front_of_the_typed_text_even_with_images() {
    let file = Attached {
        record: FileRecord {
            id: "id".into(),
            owner: ADMIN_OWNER.into(),
            name: "a.zip".into(),
            size: 1,
            sha256: None,
            state: FileState::Ready,
            machine: "child:win".into(),
            identity: String::new(),
            direct: false,
            inbox: "inbox".into(),
            path: None,
            created_at: chrono::Utc::now(),
            last_used_at: chrono::Utc::now(),
        },
        path: "/inbox/id/a.zip".into(),
    };
    let mut content: MessageContent = serde_json::from_value(json!([
        {"type": "text", "text": "see"},
        {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}},
    ]))
    .unwrap();
    prepend_content(&mut content, std::slice::from_ref(&file));
    let MessageContent::Parts(parts) = content else {
        panic!("parts stay parts");
    };
    assert_eq!(parts.len(), 2);
    let ContentPart::Text { text } = &parts[0] else {
        panic!("text first");
    };
    assert!(
        text.starts_with("<attached_file name=\"a.zip\">\n"),
        "{text}"
    );
    assert!(text.contains("\nmachine: child \"win\"\n"), "{text}");
    assert!(text.ends_with("\n</attached_file>\n\nsee"), "{text}");
}

#[test]
fn every_problem_can_be_recognised_from_its_message() {
    for problem in FileProblem::ALL {
        assert_eq!(
            FileProblem::message_of(problem.message()),
            Some(problem.message())
        );
    }
    assert_eq!(FileProblem::message_of("something else"), None);
}

#[test]
fn candidates_on_two_machines_have_no_single_machine() {
    let config = ConfigV2::from_yaml_str(
        "version: 2
connections:
  host: {driver: claude, auth: {kind: subscription}}
  away: {driver: claude, on: 'child:win', auth: {kind: subscription}}
aliases:
  here: {connection: host, model: m}
  there: {connection: away, model: m, place: 'child:win'}
",
    )
    .unwrap();
    let names = |list: &[&str]| {
        list.iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        single_machine(&config, &names(&["here"])).as_deref(),
        Some("host")
    );
    assert_eq!(
        single_machine(&config, &names(&["there"])).as_deref(),
        Some("child:win")
    );
    assert_eq!(single_machine(&config, &names(&["here", "there"])), None);
    assert_eq!(single_machine(&config, &names(&[])), None);
}

/// 本文のある、ファイル付き (空なら無し) のキューの項目。
fn item(content: &str, files: &[&str], settings: Value) -> Value {
    let mut body = queued(files, settings);
    body["content"] = json!(content);
    body
}

fn fail_message() -> Value {
    json!([{"role": "user", "content": "please fail"}])
}

impl World {
    async fn queue(&self, key: &str, body: Value) -> Value {
        let (status, response) = self
            .call("POST", &format!("/admin/chat/queue/{key}"), body)
            .await;
        assert_eq!(status, 201, "{response}");
        response["item"].clone()
    }

    async fn history_metadata(&self, key: &str) -> Vec<Value> {
        self.state
            .sessions
            .session_history(key, None, None, &[Some(ADMIN_OWNER)])
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.metadata)
            .collect()
    }

    /// 同意した turn は隔離のままで、コマンドは使えない。
    fn assert_confined(request: &TurnRequest) {
        assert!(request.isolated);
        assert!(
            request
                .claude_disallowed_tools
                .iter()
                .any(|tool| tool == "Bash"),
            "{:?}",
            request.claude_disallowed_tools
        );
    }
}

fn attached_entry(id: &str, name: &str) -> Value {
    json!({"id": id, "name": name, "size": 7, "machine": "host"})
}

#[tokio::test]
async fn several_queued_items_are_sent_together_and_listed_once() {
    let world = world().await;
    let (first, second) = (world.upload("a.zip").await, world.upload("b.zip").await);
    let key = key();
    world.hold_turn(&key).await;
    let settings = json!({});
    world
        .queue(&key, item("one", &[&first], settings.clone()))
        .await;
    world
        .queue(&key, item("two", &[&second, &first], settings.clone()))
        .await;
    world.queue(&key, item("gate", &[], settings)).await;

    let seen = world.requests().len();
    world.script.gate.notify_one();
    until(|| world.requests().len() > seen).await;
    let text = last_text(&world.last_request());
    // 本文は項目ごとにブロックが前に付いたまま連結する。同じファイルは項目の数だけ現れる。
    assert_eq!(text.matches("<attached_file").count(), 3, "{text}");
    assert!(
        text.contains("</attached_file>\n\none\n\n<attached_file"),
        "{text}"
    );
    assert!(text.ends_with("</attached_file>\n\ntwo\n\ngate"), "{text}");
    assert_eq!(
        world.last_request().file_dirs.dirs,
        [world.dir(&first), world.dir(&second)]
    );

    let expected = json!([
        attached_entry(&first, "a.zip"),
        attached_entry(&second, "b.zip")
    ]);
    // 実行中の turn を画面が読む一覧にも、保存済みの記録にも同じ形で載る。
    let (status, body) = world.call("GET", "/admin/chat/turns", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let live = body["turns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|turn| turn["conversation_key"] == key.as_str() && turn["status"] == "running")
        .expect("the merged turn is running");
    assert_eq!(live["attached_files"], expected, "{live}");
    let turn_id = live["turn_id"].as_str().unwrap().to_owned();

    world.script.gate.notify_one();
    world.settled(&key).await;
    let metadata = world.history_metadata(&key).await;
    assert!(metadata[0].get("attached_files").is_none(), "{metadata:?}");
    assert_eq!(metadata[1]["attached_files"], expected);
    // 購読の開始イベントにも載る。
    let request = Request::builder()
        .uri(format!(
            "http://localhost/admin/chat/turns/{turn_id}/events"
        ))
        .header("host", "localhost")
        .header("x-kotoyose-admin", "1")
        .body(Body::empty())
        .unwrap();
    let response = world.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let started = String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .find(|data| data["kind"] == "turn_started")
        .expect("turn_started");
    assert_eq!(started["attached_files"], expected, "{started}");
}

#[tokio::test]
async fn a_merged_send_needs_the_consent_of_every_item_that_has_files() {
    let world = world().await;
    let (first, second) = (world.upload("a.zip").await, world.upload("b.zip").await);
    let cwd = world.folder.clone();
    let sharer = json!({"model": "sharer", "cwd": cwd, "selection": consent()});

    // ファイルの無い項目の同意は要らない。
    let allowed = key();
    world.hold_turn(&allowed).await;
    world.save_folder(&allowed, &cwd).await;
    world
        .queue(&allowed, item("plain words", &[], json!({})))
        .await;
    world
        .queue(&allowed, item("a", &[&first], sharer.clone()))
        .await;
    world
        .queue(&allowed, item("b", &[&second], sharer.clone()))
        .await;
    let seen = world.requests().len();
    world.script.gate.notify_one();
    until(|| world.requests().len() > seen).await;
    world.settled(&allowed).await;
    let request = world.last_request();
    World::assert_confined(&request);
    assert_eq!(
        request.file_dirs.dirs,
        [world.dir(&first), world.dir(&second)]
    );

    // 読める接続向けに積んだ (同意の無い) ファイルは、後の項目の同意では渡さない。
    let refused = key();
    world.hold_turn(&refused).await;
    world.save_folder(&refused, &cwd).await;
    let unconsented = world.queue(&refused, item("a", &[&first], json!({}))).await;
    world.queue(&refused, item("b", &[&second], sharer)).await;
    let seen = world.requests().len();
    world.script.gate.notify_one();
    let snapshot = world.held(&refused).await;
    assert_eq!(snapshot.items.len(), 2);
    assert_eq!(world.requests().len(), seen, "no turn was started");
    let path = format!("/admin/chat/queue/{refused}");
    let (status, body) = world
        .call("POST", &format!("{path}/send-now"), json!({}))
        .await;
    assert_eq!(status, 409, "{body}");
    assert!(
        body.to_string()
            .contains(FileProblem::QueuedWithoutConsent.message()),
        "{body}"
    );
    assert_eq!(world.requests().len(), seen, "no turn was started");
    // 同意の無い項目を消せば送れる。
    let (status, body) = world
        .call(
            "DELETE",
            &format!("{path}/{}", unconsented["id"]),
            json!({}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = world
        .call("POST", &format!("{path}/send-now"), json!({}))
        .await;
    assert_eq!(status, 200, "{body}");
    until(|| world.requests().len() > seen).await;
    World::assert_confined(&world.last_request());
    let text = last_text(&world.last_request());
    assert_eq!(text.matches("<attached_file").count(), 1, "{text}");
    world.settled(&refused).await;
}

#[tokio::test]
async fn a_failed_send_or_fork_leaves_no_link_to_a_conversation_that_does_not_exist() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let source = key();
    let (status, _) = world.chat(&source, "reader", json!({})).await;
    assert_eq!(status, 200);
    for extra in [
        json!({"files": [file], "messages": fail_message()}),
        json!({"files": [file], "messages": fail_message(), "rewind": {"source_session": source}}),
        json!({"files": [file], "messages": fail_message(), "handoff": {"source_session": source}}),
    ] {
        let forked = key();
        let (status, body) = world.chat(&forked, "reader", extra.clone()).await;
        assert_ne!(status, 200, "{extra}: {body}");
        assert!(world.history_metadata(&forked).await.is_empty(), "{extra}");
        assert!(world.linked(&forked).await.is_empty(), "{extra}");
    }

    // 始まらなかった送信でも、前からある会話の結び付きは外さない。
    let (status, _) = world
        .chat(&source, "reader", json!({"files": [file]}))
        .await;
    assert_eq!(status, 200);
    let (status, _) = world
        .chat(
            &source,
            "reader",
            json!({"files": [file], "messages": fail_message()}),
        )
        .await;
    assert_ne!(status, 200);
    assert_eq!(world.linked(&source).await, std::slice::from_ref(&file));

    // 分岐元の結び付きを写した先も、始まらなければ残さない。
    let forked = key();
    let (status, _) = world
        .chat(
            &forked,
            "reader",
            json!({"messages": fail_message(), "rewind": {"source_session": source}}),
        )
        .await;
    assert_ne!(status, 200);
    assert!(world.linked(&forked).await.is_empty());
}

#[tokio::test]
async fn a_failed_continuation_leaves_no_link() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let source = key();
    let (status, _) = world
        .chat(&source, "reader", json!({"files": [file]}))
        .await;
    assert_eq!(status, 200);
    let (status, body) = world
        .call(
            "POST",
            "/admin/sessions/continue",
            json!({"source_conversation_key": source, "model": "reader", "message": "please fail"}),
        )
        .await;
    assert_ne!(status, 200, "{body}");
    // 続きの会話キーは応答に無いので、元を消すと台帳の行も消えることで確かめる。
    let (status, body) = world
        .call("DELETE", &format!("/admin/sessions/{source}"), json!({}))
        .await;
    assert_eq!(status, 204, "{body}");
    assert!(world.record(&file).await.is_none());
}

#[tokio::test]
async fn attached_files_in_the_metadata_cannot_be_supplied_by_the_client() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let fake = json!([attached_entry(&file, "a.zip")]);
    let key = key();
    let spoof = json!({
        "metadata": {"attached_files": fake},
        "attached_files": fake,
    });
    let (status, body) = world.chat(&key, "reader", spoof.clone()).await;
    assert_eq!(status, 200, "{body}");
    let (_, token) = world
        .state
        .api_keys
        .create(&key, Some("caller"))
        .await
        .unwrap();
    let request = Request::builder()
        .method("POST")
        .uri("http://localhost/v1/chat/completions")
        .header("authorization", format!("Bearer {token}"))
        .header("x-conversation-key", &key)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"model": "reader", "files": [file],
                   "metadata": spoof["metadata"], "attached_files": fake,
                   "messages": [{"role": "user", "content": "hi"}]})
            .to_string(),
        ))
        .unwrap();
    let response = world.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);
    response.into_body().collect().await.unwrap();
    let rows = world
        .state
        .sessions
        .session_history(&key, None, None, &[Some(ADMIN_OWNER), Some(&key)])
        .await
        .unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    for row in rows {
        assert!(
            row.metadata.get("attached_files").is_none(),
            "{:?}",
            row.metadata
        );
    }
}

#[tokio::test]
async fn a_grandchild_sees_the_files_of_the_conversations_above_it() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    // 根にファイルがあり、`chain[n]` は根から n 代目の子。
    let chain: Vec<String> = (0..=MAX_LINEAGE + 1).map(|_| key()).collect();
    for (generation, conversation) in chain.iter().enumerate() {
        world
            .delegation_row(conversation, generation.checked_sub(1).map(|n| &chain[n]))
            .await;
    }
    world.link_sent(&chain[0], &file).await;
    let shown_to = async |parent: &str, model: &str| {
        let child = key();
        world.delegated_turn(&child, parent, model).await;
        world.last_request().file_dirs.dirs
    };
    let visible = [world.dir(&file)];
    // 親を辿るのは `MAX_LINEAGE` 代まで。
    assert_eq!(shown_to(&chain[1], "reader").await, visible);
    assert_eq!(shown_to(&chain[MAX_LINEAGE - 1], "reader").await, visible);
    assert!(shown_to(&chain[MAX_LINEAGE], "reader").await.is_empty());
    // 学習されうる接続には、何代離れていても渡さない。
    assert!(shown_to(&chain[1], "sharer").await.is_empty());

    // 親が互いを指していても終わる。
    let (a, b) = (key(), key());
    world.delegation_row(&a, Some(&b)).await;
    world.delegation_row(&b, Some(&a)).await;
    assert!(shown_to(&a, "reader").await.is_empty());
}

/// 積んだだけのファイルは、後の turn にも分岐にも見せない (同意していない文のファイルのため)。
#[tokio::test]
async fn a_file_that_was_only_queued_is_never_shown() {
    let world = world().await;
    let file = world.upload("a.zip").await;
    let source = key();
    world.hold_turn(&source).await;
    let path = format!("/admin/chat/queue/{source}");
    let (status, body) = world.call("POST", &path, queued(&[&file], json!({}))).await;
    assert_eq!(status, 201, "{body}");
    let (_, list) = world.call("GET", &path, json!({})).await;
    let item = list["items"][0]["id"].clone();
    let item = item
        .as_str()
        .map_or_else(|| item.to_string(), str::to_owned);
    let (status, body) = world
        .call("DELETE", &format!("{path}/{item}"), json!({}))
        .await;
    assert!(status < 300, "{status} {body} {list}");
    world.script.gate.notify_one();
    world.settled(&source).await;
    assert_eq!(world.linked(&source).await, std::slice::from_ref(&file));

    let (status, body) = world.chat(&source, "reader", json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(world.last_request().file_dirs, Default::default());
    let forked = key();
    let (status, body) = world
        .chat(
            &forked,
            "reader",
            json!({"rewind": {"source_session": source}}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(world.linked(&forked).await.is_empty());
    assert_eq!(world.last_request().file_dirs, Default::default());

    // 一度送れば、続く turn にも見せる。
    let (status, body) = world
        .chat(&source, "reader", json!({"files": [file]}))
        .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = world.chat(&source, "reader", json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(world.last_request().file_dirs.dirs, [world.dir(&file)]);
}

impl World {
    /// 前の turn で送ったことにする。
    async fn link_sent(&self, conversation: &str, file: &str) {
        let now = chrono::Utc::now();
        assert!(
            self.state
                .sessions
                .link_file(conversation, file, now)
                .await
                .unwrap()
        );
        self.state
            .sessions
            .record_received(kotoyose_storage::InteractionRecord {
                conversation_key: Some(conversation.to_owned()),
                api_key_name: Some(ADMIN_OWNER.into()),
                model: "reader".into(),
                metadata: json!({"attached_files": [{"id": file}]}),
                ..Default::default()
            })
            .await
            .unwrap();
    }

    /// `parent` から委譲された会話の記録を 1 件置く。
    async fn delegation_row(&self, key: &str, parent: Option<&String>) {
        let metadata = parent.map_or_else(
            || json!({}),
            |parent| json!({"parent_conversation_key": parent}),
        );
        self.state
            .sessions
            .record_received(kotoyose_storage::InteractionRecord {
                conversation_key: Some(key.to_owned()),
                api_key_name: Some(ADMIN_OWNER.into()),
                model: "reader".into(),
                metadata,
                ..Default::default()
            })
            .await
            .unwrap();
    }

    async fn delegated_turn(&self, child: &str, parent: &str, model: &str) {
        let body = serde_json::from_value(json!({
            "model": model, "stream": true,
            "messages": [{"role": "user", "content": "work on it"}],
        }))
        .unwrap();
        let origin = TurnOrigin::Delegated(DelegatedFrom {
            parent_conversation_key: parent.to_owned(),
            parent_turn_id: "turn".into(),
            parent_alias: "reader".into(),
            task_id: "task".into(),
            mode: "delegate",
            scope: "conversation",
            advice: None,
        });
        let seen = self.requests().len();
        start_turn(self.state.clone(), start(child, body, origin))
            .await
            .unwrap();
        until(|| self.requests().len() > seen).await;
        self.settled(child).await;
    }
}
