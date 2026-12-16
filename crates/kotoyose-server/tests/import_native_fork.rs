//! 取り込んだ Claude Code の会話を、同じ条件の Claude Code alias で続けると、
//! テキストの引き継ぎではなく元のセッションからの分岐 (`--fork-session`) になる。
//! 条件を満たさなければ従来どおり履歴をテキストで引き継ぐ。元の transcript は書き換えない。
use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use kotoyose_domain::{ConfigV2, TurnEvent};
use kotoyose_runtime::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tower::ServiceExt;

const SESSION: &str = "11111111-2222-3333-4444-555555555555";
const SOURCE_KEY: &str = "host:claude:11111111-2222-3333-4444-555555555555";

#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<TurnRequest>>,
    /// 分岐での起動を失敗させる (CLI が元のセッションを再開できない場合)。
    refuse_forks: AtomicBool,
}

#[async_trait]
impl AgentDriver for Fake {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let fork = req.fork_from.is_some();
        self.requests.lock().unwrap().push(req);
        if fork && self.refuse_forks.load(Ordering::SeqCst) {
            return Ok(Box::pin(futures_util::stream::iter([TurnEvent::Error {
                code: "process_failed".into(),
                message: "no conversation found".into(),
                retryable: false,
            }])));
        }
        Ok(Box::pin(futures_util::stream::iter([
            TurnEvent::TextDelta {
                text: "hello".into(),
                block: None,
            },
            TurnEvent::Done {
                runtime_session_id: Some("forked-session".into()),
                finish_reason: "stop".into(),
            },
        ])))
    }
}

struct Fixture {
    state: Arc<AppState>,
    fake: Arc<Fake>,
    app: Router,
    home: tempfile::TempDir,
    work: PathBuf,
    _work: tempfile::TempDir,
}

fn setup() -> Fixture {
    let home = tempfile::tempdir().unwrap();
    let work_dir = tempfile::tempdir().unwrap();
    let work = work_dir.path().canonicalize().unwrap();
    let yaml = format!(
        "
version: 2
connections:
  cli: {{driver: claude, on: local, auth: {{kind: subscription}}}}
  codex: {{driver: codex, on: local, auth: {{kind: subscription}}}}
models:
  claude/claude-opus-5-5: {{connections: [cli]}}
aliases:
  opus: {{connection: cli, model: claude-opus-5-5, cwd: '{work}'}}
  sonnet: {{connection: cli, model: claude-sonnet-5-5, cwd: '{work}'}}
  gpt: {{connection: codex, model: gpt-6, cwd: '{work}'}}
",
        work = work.display()
    );
    let fake = Arc::new(Fake::default());
    let drivers: HashMap<String, Arc<dyn AgentDriver>> = ["cli", "codex"]
        .into_iter()
        .map(|name| (name.to_owned(), fake.clone() as Arc<dyn AgentDriver>))
        .collect();
    let mut state = AppState::with_drivers(
        ConfigV2::from_yaml_str(&yaml).expect("config"),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
        drivers,
    );
    Arc::get_mut(&mut state).unwrap().import_home = Some(home.path().to_owned());
    let app = build_router(state.clone());
    Fixture {
        state,
        fake,
        app,
        home,
        work,
        _work: work_dir,
    }
}

impl Fixture {
    /// Claude Code の transcript を `~/.claude/projects/` に置き、バイト列を返す。
    fn transcript(&self, cwd: &str) -> (PathBuf, Vec<u8>) {
        let dir = self.home.path().join(".claude/projects/-work-app");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{SESSION}.jsonl"));
        let body = format!(
            "{}\n{}\n",
            json!({"type":"user","cwd":cwd,"sessionId":SESSION,"uuid":"u1","message":{"role":"user","content":"imported question"}}),
            json!({"type":"assistant","cwd":cwd,"sessionId":SESSION,"uuid":"a1","message":{"role":"assistant","content":"imported answer"}}),
        );
        std::fs::write(&path, &body).unwrap();
        (path, body.into_bytes())
    }

    /// 取り込み済みの 1 ターン。取り込み処理が作る行と同じ形。
    async fn import(&self, source: &str, provider: &str, model: &str) -> String {
        let key = format!("host:{provider}:{SESSION}");
        let id = self
            .state
            .sessions
            .record_received(kotoyose_storage::InteractionRecord {
                conversation_key: Some(key.clone()),
                runtime_session_id: Some(SESSION.into()),
                provider: Some(provider.into()),
                model: model.into(),
                source: Some(source.into()),
                prompt: "imported question".into(),
                received_at: chrono::Utc::now(),
                metadata: json!({"is_subagent": false}),
                ..Default::default()
            })
            .await
            .unwrap();
        self.state
            .sessions
            .record_completed(id, "imported answer", None, None)
            .await
            .unwrap();
        key
    }

    async fn preview(&self, model: &str) -> Value {
        let (status, body) = send(
            &self.app,
            request(
                "POST",
                "/admin/sessions/handoff-preview",
                json!({"source_conversation_key": SOURCE_KEY, "source_provider": "claude",
                    "source_runtime_session_id": SESSION, "model": model}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    /// Console の「Fork & send」と同じ、`handoff` を付けた最初のターン。
    async fn send_forked_turn(&self, key: &str, model: &str, source_key: &str) -> Value {
        let mut turn = request(
            "POST",
            "/admin/chat/completions",
            json!({"model": model, "messages": [{"role": "user", "content": "next question"}],
                "handoff": {"source_session": source_key, "source_provider": "claude",
                    "source_runtime_session_id": SESSION}}),
        );
        turn.headers_mut()
            .insert("x-conversation-key", key.parse().unwrap());
        let (status, body) = send(&self.app, turn).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    fn requests(&self) -> Vec<TurnRequest> {
        std::mem::take(&mut *self.fake.requests.lock().unwrap())
    }
}

fn request(method: &str, path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(format!("http://localhost{path}"))
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("request")
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.clone().oneshot(request).await.expect("router");
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn assert_text_handoff(requests: &[TurnRequest]) {
    assert_eq!(requests.len(), 1);
    assert!(requests[0].fork_from.is_none());
    assert!(requests[0].resume_session_id.is_none());
    let context = requests[0].system_prompt.as_deref().unwrap_or_default();
    assert!(context.contains("imported question") && context.contains("imported answer"));
}

#[tokio::test]
async fn the_same_folder_and_model_fork_the_imported_session_natively() {
    let fixture = setup();
    let (path, bytes) = fixture.transcript(&fixture.work.to_string_lossy());
    let source = fixture.import("import", "claude", "claude-opus-5-5").await;
    assert_eq!(fixture.preview("opus").await["native"], true);

    fixture.send_forked_turn("forked", "opus", &source).await;

    let requests = fixture.requests();
    assert_eq!(requests.len(), 1);
    let fork = requests[0].fork_from.as_ref().expect("native fork");
    assert_eq!(
        (fork.session_id.as_str(), fork.at.as_deref()),
        (SESSION, None)
    );
    // 履歴をテキストで渡さず、Claude Code のセッションそのものを引き継ぐ。
    assert!(requests[0].system_prompt.is_none());
    assert_eq!(std::fs::read(path).unwrap(), bytes);

    let (_, detail) = send(
        &fixture.app,
        request("GET", "/admin/sessions/forked", Value::Null),
    )
    .await;
    assert_eq!(detail["handoff"]["kind"], "rewind");
    assert_eq!(detail["handoff"]["mode"], "native");
    // 次のターンは、分岐してできたセッションを再開する。
    let mut next = request(
        "POST",
        "/admin/chat/completions",
        json!({"model": "opus", "messages": [{"role": "user", "content": "again"}]}),
    );
    next.headers_mut()
        .insert("x-conversation-key", "forked".parse().unwrap());
    assert_eq!(send(&fixture.app, next).await.0, StatusCode::OK);
    let requests = fixture.requests();
    assert!(requests[0].fork_from.is_none());
    assert_eq!(
        requests[0].resume_session_id.as_deref(),
        Some("forked-session")
    );
}

#[tokio::test]
async fn a_dated_model_id_in_the_transcript_still_matches() {
    let fixture = setup();
    fixture.transcript(&fixture.work.to_string_lossy());
    fixture
        .import("import", "claude", "claude-opus-5-5-20261201")
        .await;
    assert_eq!(fixture.preview("opus").await["native"], true);
}

#[tokio::test]
async fn a_different_folder_model_or_driver_hands_the_text_over() {
    // 作業フォルダが違う。
    let fixture = setup();
    let (path, bytes) = fixture.transcript("/somewhere/else");
    let source = fixture.import("import", "claude", "claude-opus-5-5").await;
    assert_eq!(fixture.preview("opus").await["native"], false);
    fixture
        .send_forked_turn("other-folder", "opus", &source)
        .await;
    assert_text_handoff(&fixture.requests());
    assert_eq!(std::fs::read(path).unwrap(), bytes);

    // モデルが違う。
    let fixture = setup();
    fixture.transcript(&fixture.work.to_string_lossy());
    let source = fixture.import("import", "claude", "claude-opus-5-5").await;
    assert_eq!(fixture.preview("sonnet").await["native"], false);
    fixture
        .send_forked_turn("other-model", "sonnet", &source)
        .await;
    assert_text_handoff(&fixture.requests());

    // Claude Code ではない実行先。
    let fixture = setup();
    fixture.transcript(&fixture.work.to_string_lossy());
    let source = fixture.import("import", "claude", "claude-opus-5-5").await;
    assert_eq!(fixture.preview("gpt").await["native"], false);
    fixture
        .send_forked_turn("other-driver", "gpt", &source)
        .await;
    assert_text_handoff(&fixture.requests());
}

#[tokio::test]
async fn a_missing_transcript_hands_the_text_over() {
    let fixture = setup();
    let source = fixture.import("import", "claude", "claude-opus-5-5").await;
    assert_eq!(fixture.preview("opus").await["native"], false);
    fixture
        .send_forked_turn("no-transcript", "opus", &source)
        .await;
    assert_text_handoff(&fixture.requests());
}

#[tokio::test]
async fn a_codex_import_hands_the_text_over() {
    let fixture = setup();
    fixture.transcript(&fixture.work.to_string_lossy());
    let source = fixture.import("import", "codex", "gpt-6").await;
    let (_, preview) = send(
        &fixture.app,
        request(
            "POST",
            "/admin/sessions/handoff-preview",
            json!({"source_conversation_key": source, "source_provider": "codex",
                "source_runtime_session_id": SESSION, "model": "gpt"}),
        ),
    )
    .await;
    assert_eq!(preview["native"], false);
    let mut turn = request(
        "POST",
        "/admin/chat/completions",
        json!({"model": "gpt", "messages": [{"role": "user", "content": "next"}],
            "handoff": {"source_session": source, "source_provider": "codex",
                "source_runtime_session_id": SESSION}}),
    );
    turn.headers_mut()
        .insert("x-conversation-key", "codex-fork".parse().unwrap());
    assert_eq!(send(&fixture.app, turn).await.0, StatusCode::OK);
    assert_text_handoff(&fixture.requests());
}

#[tokio::test]
async fn a_fork_the_cli_cannot_start_falls_back_to_the_text() {
    let fixture = setup();
    let (path, bytes) = fixture.transcript(&fixture.work.to_string_lossy());
    let source = fixture.import("import", "claude", "claude-opus-5-5").await;
    fixture.fake.refuse_forks.store(true, Ordering::SeqCst);

    fixture.send_forked_turn("refused", "opus", &source).await;

    let requests = fixture.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].fork_from.is_some());
    assert_text_handoff(&requests[1..]);
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}
