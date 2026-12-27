//! 認証ディレクトリのない隔離 Claude は、会話ごとの置き場でセッションを次の turn へ引き継ぐ。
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
    path::Path,
    sync::{Arc, Mutex},
};
use tower::ServiceExt;

const YAML: &str = "
version: 2
connections:
  open: {driver: claude, on: local, auth: {kind: subscription}, data_policy: trains}
  home: {driver: claude, on: local, auth: {kind: subscription, config_dir: /tmp/kotoyose-test-claude-home}}
models:
  claude/open-model: {connections: [open]}
toolsets:
  coding: {}
places:
  host: {on: host}
aliases:
  open: {connection: open, model: open-model}
  home: {connection: home, model: home-model}
";

/// 実物の Claude Code を模す。置き場があれば `projects/p/<id>.jsonl` へ保存し、
/// 保存済みでない `--resume` は即失敗する (置き場がなければ resume の検査はしない)。
#[derive(Default)]
struct Fake(Mutex<Vec<TurnRequest>>);

#[async_trait]
impl AgentDriver for Fake {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let mut session = req.resume_session_id.clone();
        if let Some(dir) = &req.claude_config_dir {
            let project = dir.join("projects/p");
            let fork = req.fork_from.as_ref().map(|fork| &fork.session_id);
            for id in req.resume_session_id.iter().chain(fork) {
                if !project.join(format!("{id}.jsonl")).is_file() {
                    return Ok(Box::pin(futures_util::stream::iter([TurnEvent::Error {
                        code: "process_failed".into(),
                        message: "process failed: process exited unexpectedly".into(),
                        retryable: false,
                    }])));
                }
            }
            let id = if fork.is_some() {
                "forked".to_owned()
            } else {
                session.take().unwrap_or_else(|| "sess-1".into())
            };
            std::fs::create_dir_all(&project).unwrap();
            std::fs::write(project.join(format!("{id}.jsonl")), "x").unwrap();
            session = Some(id);
        }
        let _ = req.turn_reference.set("ref".into());
        self.0.lock().unwrap().push(req);
        Ok(Box::pin(futures_util::stream::iter([TurnEvent::Done {
            runtime_session_id: session,
            finish_reason: "stop".into(),
        }])))
    }
}

fn setup(sessions: &Path) -> (Arc<AppState>, Arc<Fake>, Router) {
    let fake = Arc::new(Fake::default());
    let drivers: HashMap<String, Arc<dyn AgentDriver>> = ["open", "home"]
        .into_iter()
        .map(|name| (name.to_owned(), fake.clone() as Arc<dyn AgentDriver>))
        .collect();
    let mut state = AppState::with_drivers(
        ConfigV2::from_yaml_str(YAML).expect("config"),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
        drivers,
    );
    Arc::get_mut(&mut state).unwrap().claude_sessions_dir = sessions.to_owned();
    let app = build_router(state.clone());
    (state, fake, app)
}

fn request(method: &str, path: &str, body: Value, key: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("http://localhost{path}"))
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1")
        .header("content-type", "application/json");
    if let Some(key) = key {
        builder = builder.header("x-conversation-key", key);
    }
    builder.body(Body::from(body.to_string())).expect("request")
}

async fn turn(app: &Router, model: &str, key: &str, extra: Value) -> StatusCode {
    let mut body =
        json!({"model": model, "stream": true, "messages": [{"role":"user","content":"hi"}]});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let response = app
        .clone()
        .oneshot(request("POST", "/admin/chat/completions", body, Some(key)))
        .await
        .expect("router");
    let status = response.status();
    // 保存は配信を流し切ったときに完了する。
    response.into_body().collect().await.expect("stream");
    status
}

fn dirs(fake: &Fake) -> Vec<Option<std::path::PathBuf>> {
    fake.0
        .lock()
        .unwrap()
        .iter()
        .map(|req| req.claude_config_dir.clone())
        .collect()
}

#[tokio::test]
async fn consecutive_turns_share_one_directory_and_the_second_resumes() {
    let sessions = tempfile::tempdir().unwrap();
    let (_state, fake, app) = setup(sessions.path());
    assert_eq!(turn(&app, "open", "c1", json!({})).await, StatusCode::OK);
    assert_eq!(turn(&app, "open", "c1", json!({})).await, StatusCode::OK);
    {
        let requests = fake.0.lock().unwrap();
        assert_eq!(requests.len(), 2, "the fake CLI refused to resume");
        let dir = requests[0].claude_config_dir.clone().expect("directory");
        assert!(dir.starts_with(sessions.path()) && dir.is_dir());
        assert_eq!(requests[1].claude_config_dir.as_ref(), Some(&dir));
        assert!(requests.iter().all(|req| req.isolated));
        assert_eq!(requests[1].resume_session_id.as_deref(), Some("sess-1"));
    }
    // 別の会話は別のディレクトリで、前の会話のセッションは見えない。
    assert_eq!(turn(&app, "open", "c2", json!({})).await, StatusCode::OK);
    let others = dirs(&fake);
    assert_ne!(others[2], others[0]);
    assert!(others[2].as_ref().unwrap().is_dir());
}

/// Chat の選択で 1 回送る。
async fn choose(app: &Router, key: &str, selection: Value) {
    let mut selection = selection;
    selection["model"] = json!("claude/open-model");
    selection["place"] = json!("host");
    let status = turn(
        app,
        "claude/open-model",
        key,
        json!({"selection": selection}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

fn resumed(fake: &Fake) -> Vec<Option<String>> {
    fake.0
        .lock()
        .unwrap()
        .iter()
        .map(|req| req.resume_session_id.clone())
        .collect()
}

#[tokio::test]
async fn another_effort_or_toolset_continues_the_same_session() {
    let sessions = tempfile::tempdir().unwrap();
    let (_state, fake, app) = setup(sessions.path());
    choose(&app, "c1", json!({"effort": "medium"})).await;
    choose(&app, "c1", json!({"effort": "high"})).await;
    choose(&app, "c1", json!({"effort": "high", "toolset": "coding"})).await;
    choose(&app, "c1", json!({})).await;
    // 同じモデル・接続・場所の alias へ替えても続ける。
    assert_eq!(turn(&app, "open", "c1", json!({})).await, StatusCode::OK);
    let same = Some("sess-1".to_owned());
    assert_eq!(
        resumed(&fake),
        [None, same.clone(), same.clone(), same.clone(), same]
    );
    // ほかの会話のセッションは続けない。
    choose(&app, "c2", json!({"effort": "low"})).await;
    assert_eq!(resumed(&fake)[5], None);
}

#[tokio::test]
async fn another_connection_does_not_continue_the_session() {
    let sessions = tempfile::tempdir().unwrap();
    let (state, fake, app) = setup(sessions.path());
    choose(&app, "c1", json!({"effort": "medium"})).await;
    assert_eq!(turn(&app, "home", "c1", json!({})).await, StatusCode::OK);
    assert_eq!(resumed(&fake), [None, None]);
    // 前の内容を知らずに始めたことを、2 つ目の turn にだけ残す。
    let rows = state
        .sessions
        .get_session_detail("c1", None, None, Some("admin"))
        .await
        .unwrap()
        .unwrap()
        .interactions;
    let mut warnings = Vec::new();
    for row in &rows {
        let events = state.sessions.list_events(row.id).await.unwrap();
        warnings.push(
            events
                .iter()
                .filter(|event| event.kind == "warning")
                .count(),
        );
    }
    assert_eq!(warnings, [0, 1]);
}

#[tokio::test]
async fn connections_with_an_auth_directory_get_no_session_directory() {
    let sessions = tempfile::tempdir().unwrap();
    let (_state, fake, app) = setup(sessions.path());
    // 学習不可でも隔離しない alias / 認証ディレクトリを持つ接続は従来どおり。
    assert_eq!(turn(&app, "home", "c1", json!({})).await, StatusCode::OK);
    assert_eq!(dirs(&fake), vec![None]);
    assert_eq!(std::fs::read_dir(sessions.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn deleting_the_conversation_removes_its_directory() {
    let sessions = tempfile::tempdir().unwrap();
    let (_state, fake, app) = setup(sessions.path());
    assert_eq!(turn(&app, "open", "c1", json!({})).await, StatusCode::OK);
    assert_eq!(turn(&app, "open", "c2", json!({})).await, StatusCode::OK);
    let dirs = dirs(&fake);
    let (first, second) = (dirs[0].clone().unwrap(), dirs[1].clone().unwrap());
    let response = app
        .clone()
        .oneshot(request("DELETE", "/admin/sessions/c1", json!({}), None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(!first.exists());
    assert!(second.exists());
}

#[tokio::test]
async fn rewind_fork_copies_the_source_session_into_the_new_directory() {
    let sessions = tempfile::tempdir().unwrap();
    let (state, fake, app) = setup(sessions.path());
    // 分岐元の会話: 1 turn 実行して、セッションを置き場へ保存させる。
    assert_eq!(
        turn(&app, "open", "source", json!({})).await,
        StatusCode::OK
    );
    let source = dirs(&fake)[0].clone().unwrap();
    assert!(source.join("projects/p/sess-1.jsonl").is_file());
    let rows = state
        .sessions
        .get_session_detail("source", None, None, Some("admin"))
        .await
        .unwrap()
        .unwrap()
        .interactions;
    assert_eq!(rows[0].runtime_session_id.as_deref(), Some("sess-1"));
    // 2 turn 目を作り、その手前で巻き戻して別の会話へ分岐する。
    assert_eq!(
        turn(&app, "open", "source", json!({})).await,
        StatusCode::OK
    );
    let rows = state
        .sessions
        .get_session_detail("source", None, None, Some("admin"))
        .await
        .unwrap()
        .unwrap()
        .interactions;
    let cut = rows[1].id;
    let status = turn(
        &app,
        "open",
        "fork",
        json!({"messages":[{"role":"user","content":"edited"}],
               "rewind":{"source_session":"source","before_interaction":cut}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let requests = fake.0.lock().unwrap();
    let forked = requests.last().unwrap();
    assert_eq!(
        forked
            .fork_from
            .as_ref()
            .map(|fork| fork.session_id.as_str()),
        Some("sess-1")
    );
    let dest = forked.claude_config_dir.clone().unwrap();
    assert_ne!(dest, source);
    assert!(dest.join("projects/p/sess-1.jsonl").is_file());
    // 分岐元の置き場そのものは新しい実行へ渡さない。
    assert!(!dest.starts_with(&source));
    drop(requests);
    // 分岐した会話で effort を変えても、分岐した時点へ戻らずに続ける。
    choose(&app, "fork", json!({"effort": "high"})).await;
    let requests = fake.0.lock().unwrap();
    let next = requests.last().unwrap();
    assert!(next.fork_from.is_none());
    assert_eq!(next.resume_session_id.as_deref(), Some("forked"));
}
