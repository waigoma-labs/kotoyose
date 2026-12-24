//! 再起動で止まった turn を再開する条件。更新の割り込みか停止中の失敗で turn を止め、起動時の処理を呼ぶ。
use super::plan_resumes;
use crate::{
    ADMIN_OWNER, AdminAuthConfig, AppState, build_router,
    delegation::{Notice, TaskStatus, recover},
    turn_start::{TurnOrigin, TurnStart, start_turn},
    turns::LiveTurn,
};
use async_trait::async_trait;
use axum::{body::Body, http::Request};
use chrono::Utc;
use kotoyose_domain::{ConfigV2, TurnEvent};
use kotoyose_protocol::MessageContent;
use kotoyose_runtime::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
use kotoyose_storage::{InteractionRecord, RESTART_REASON, StoragePool, meta};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use tower::ServiceExt;

const YAML: &str = "version: 2
connections:
  sub: {driver: claude, data_policy: no_training, auth: {kind: api_key, env: PATH}}
  plain: {driver: openai, auth: {kind: local_llm, base_url: 'http://localhost:9'}}
aliases:
  boss: {connection: sub, model: m, allow_cwd_override: true, cwd_allowed_roots: ['/tmp']}
  flat: {connection: plain, model: m}
";
const KEY: &str = "interrupted";

/// 先頭の語で振る舞いを選ぶ偽の driver。`hang` は止めるまで、`die` は合図まで動いて失敗し、
/// `silent` はセッションを知らせない。
#[derive(Default)]
struct Script {
    seen: Mutex<Vec<TurnRequest>>,
    hang_resume: AtomicBool,
    /// 再開の turn が出力を出さないまま動き続ける。
    mute_resume: AtomicBool,
    die: Arc<Notify>,
}

fn text_of(request: &TurnRequest) -> String {
    match &request.messages.last().expect("a message").content {
        MessageContent::Text(text) => text.clone(),
        MessageContent::Parts(parts) => format!("{parts:?}"),
    }
}

#[async_trait]
impl AgentDriver for Script {
    async fn run_turn(&self, request: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let task = text_of(&request);
        let report = request.session_restarted.clone();
        self.seen.lock().unwrap().push(request);
        let mute =
            task.contains("<restart-notification>") && self.mute_resume.load(Ordering::SeqCst);
        let hang = task.starts_with("hang")
            || (task.contains("<restart-notification>") && self.hang_resume.load(Ordering::SeqCst));
        let die = self.die.clone();
        Ok(Box::pin(async_stream::stream! {
            if !task.starts_with("silent") {
                report.announce("sess-1");
            }
            if mute {
                futures_util::future::pending::<()>().await;
            }
            // 本文は伏せ字の確認で少し保たれるので、すぐに流れる道具の呼び出しを出力にする。
            yield TurnEvent::ToolCall {
                id: "1".into(),
                name: "Bash".into(),
                kind: "execute".into(),
                title: "ls".into(),
                status: "running".into(),
                input: None,
            };
            if hang || task.starts_with("silent") {
                futures_util::future::pending::<()>().await;
            }
            if task.starts_with("die") {
                die.notified().await;
                yield TurnEvent::Error {
                    code: "process_failed".into(),
                    message: "the CLI was killed".into(),
                    retryable: false,
                };
                return;
            }
            yield TurnEvent::Done {
                runtime_session_id: Some("sess-1".into()),
                finish_reason: "stop".into(),
            };
        }))
    }
}

struct World {
    state: Arc<AppState>,
    script: Arc<Script>,
}

async fn until(mut condition: impl AsyncFnMut() -> bool) {
    for _ in 0..500 {
        if condition().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the condition never held");
}

impl World {
    fn new() -> Self {
        let script = Arc::new(Script::default());
        let drivers: HashMap<String, Arc<dyn AgentDriver>> = ["sub", "plain"]
            .into_iter()
            .map(|name| (name.to_owned(), script.clone() as Arc<dyn AgentDriver>))
            .collect();
        let state = AppState::with_drivers(
            ConfigV2::from_yaml_str(YAML).unwrap(),
            None,
            StoragePool::memory(),
            AdminAuthConfig::new("admin", None),
            None,
            drivers,
        );
        crate::queue::install_release_hook(&state);
        Self { state, script }
    }

    async fn send(&self, model: &str, text: &str) -> Arc<LiveTurn> {
        self.send_to(KEY, model, text).await
    }

    async fn send_to(&self, key: &str, model: &str, text: &str) -> Arc<LiveTurn> {
        let seen = self.requests().len();
        let turn = start_turn(
            self.state.clone(),
            TurnStart {
                policy: None,
                owner: ADMIN_OWNER.into(),
                conversation_key: key.into(),
                body: serde_json::from_value(json!({
                    "model": model, "stream": true, "cwd": (model == "boss").then_some("/tmp"),
                    "messages": [{"role": "user", "content": text}],
                }))
                .unwrap(),
                approvals: false,
                origin: TurnOrigin::Direct,
                default_timeout_seconds: None,
            },
        )
        .await
        .unwrap();
        until(async || self.requests().len() > seen).await;
        turn
    }

    fn requests(&self) -> Vec<TurnRequest> {
        self.script.seen.lock().unwrap().clone()
    }

    async fn latest(&self) -> InteractionRecord {
        self.state
            .sessions
            .latest_parent_turn(ADMIN_OWNER, KEY)
            .await
            .unwrap()
            .unwrap()
    }

    async fn row(&self, id: i64) -> InteractionRecord {
        self.state.sessions.find_by_id(id).await.unwrap().unwrap()
    }

    /// turn の記録と後始末が済んで、会話が空くまで待つ。
    async fn settled(&self) -> InteractionRecord {
        until(async || {
            self.latest().await.status != "in_progress"
                && self.state.turns.reserve(ADMIN_OWNER, KEY).is_ok()
        })
        .await;
        self.latest().await
    }

    /// 更新の割り込みで止める。セッション ID が行に残ってから止める。
    async fn interrupt(&self) -> InteractionRecord {
        until(async || self.latest().await.metadata[meta::RESUME_SESSION] == "sess-1").await;
        assert_eq!(self.state.turns.cancel_all_for_update(), 1);
        self.settled().await
    }

    async fn restart(&self) {
        plan_resumes(&self.state).await;
        recover(self.state.clone()).await;
    }

    async fn queue(&self, text: &str) {
        self.state
            .sessions
            .enqueue_message(
                KEY,
                &json!(text),
                &json!({"model": "boss", "selection": null, "reasoning_effort": null,
                        "cwd": null, "approvals": false}),
                crate::queue::LIMITS,
            )
            .await
            .unwrap();
    }

    async fn hold(&self) -> Option<String> {
        let snapshot = self.state.sessions.queue_snapshot(KEY).await.unwrap();
        snapshot.hold.map(|hold| hold.reason)
    }

    async fn unread(&self) -> bool {
        let unread = self
            .state
            .sessions
            .unread_conversations(ADMIN_OWNER)
            .await
            .unwrap();
        unread.iter().any(|row| row.conversation_key == KEY)
    }

    async fn assert_not_resumed(&self, id: i64, requests: usize) {
        self.restart().await;
        assert_eq!(self.requests().len(), requests);
        assert_eq!(self.row(id).await.metadata[meta::AUTO_RESUME], "skipped");
    }
}

#[tokio::test]
async fn a_turn_cut_off_by_shutdown_resumes_once_and_releases_the_restart_hold() {
    let world = World::new();
    world.send("boss", "die after the Host stops").await;
    world.queue("queued while running").await;
    until(async || world.latest().await.metadata[meta::RESUME_SESSION] == "sess-1").await;
    world.state.begin_shutdown();
    world.script.die.notify_one();
    let stopped = world.settled().await;
    assert_eq!(stopped.error_message.as_deref(), Some(RESTART_REASON));
    assert_eq!(stopped.metadata[meta::STOPPED]["cause"], "host_restart");
    assert_eq!(world.hold().await.as_deref(), Some("host_restart"));

    world.state.work.drain(false);
    plan_resumes(&world.state).await;
    assert_eq!(
        world.row(stopped.id).await.metadata[meta::AUTO_RESUME],
        "pending"
    );
    assert!(
        !world.unread().await,
        "the resumed turn reports the outcome"
    );
    recover(world.state.clone()).await;
    // 再開が終わると、再起動で保留になったキューも流れる。
    until(async || world.requests().len() == 3).await;
    world.settled().await;

    let requests = world.requests();
    let resumed = &requests[1];
    assert_eq!(resumed.resume_session_id.as_deref(), Some("sess-1"));
    assert!(resumed.session_restarted.resume_required());
    assert_eq!(resumed.cwd.as_deref(), Some("/tmp"));
    assert!(resumed.approvals.is_none());
    assert!(text_of(resumed).contains("<restart-notification>"));
    assert_eq!(text_of(&requests[2]), "queued while running");
    assert_eq!(
        world.row(stopped.id).await.metadata[meta::AUTO_RESUME],
        "done"
    );
    assert_eq!(world.hold().await, None);

    world.restart().await;
    assert_eq!(world.requests().len(), 3, "one stopped turn, one resume");
}

#[tokio::test]
async fn an_update_interrupt_resumes_and_keeps_other_holds() {
    let world = World::new();
    world.send("boss", "hang").await;
    let stopped = world.interrupt().await;
    world.queue("waiting for the owner").await;
    world
        .state
        .sessions
        .release_queue_hold(KEY, "host_restart")
        .await
        .unwrap();
    world
        .state
        .sessions
        .hold_queue(KEY, "failed")
        .await
        .unwrap();

    world.restart().await;
    let row = world.settled().await;
    assert_eq!(row.metadata[meta::TURN_ORIGIN], "resume");
    assert_eq!(row.metadata[meta::RESUMED_FROM], stopped.id);
    assert_eq!(world.hold().await.as_deref(), Some("failed"));
    assert_eq!(world.requests().len(), 2);
}

/// 最初の turn が完了していない会話でも、次の送信は同じ CLI のセッションを続ける。
#[tokio::test]
async fn a_message_after_a_stopped_or_failed_first_turn_continues_its_session() {
    for (first, code) in [("hang", "cancelled"), ("die", "process_failed")] {
        let world = World::new();
        let turn = world.send("boss", first).await;
        until(async || world.latest().await.metadata[meta::RESUME_SESSION] == "sess-1").await;
        if first == "hang" {
            assert!(world.state.turns.cancel(&turn.turn_id));
        } else {
            world.script.die.notify_one();
        }
        assert_eq!(world.settled().await.status, "failed", "{code}");
        // Host を起動し直した後も同じ (メモリの記憶には頼らない)。
        world.state.runtime.sessions.remove(KEY);
        world.send("boss", "continue").await;
        let requests = world.requests();
        assert_eq!(
            requests[1].resume_session_id.as_deref(),
            Some("sess-1"),
            "{code}"
        );
    }
}

/// 出力が始まる前に止めた turn のセッションは、CLI が保存していないので再開先にしない。
#[tokio::test]
async fn a_session_that_was_never_reported_is_not_resumed() {
    let world = World::new();
    let turn = world.send("boss", "silent").await;
    assert!(world.state.turns.cancel(&turn.turn_id));
    world.settled().await;
    world.send("boss", "continue").await;
    assert_eq!(world.requests()[1].resume_session_id, None);
}

#[tokio::test]
async fn a_turn_the_owner_stopped_is_not_resumed() {
    let world = World::new();
    let turn = world.send("boss", "hang").await;
    let app = build_router(world.state.clone());
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "http://localhost/admin/chat/turns/{}/cancel",
                    turn.turn_id
                ))
                .header("origin", "http://localhost")
                .header("x-kotoyose-admin", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 202);
    let stopped = world.settled().await;
    assert_eq!(stopped.metadata[meta::STOP_REQUESTED], true);
    assert_eq!(stopped.metadata[meta::STOPPED], Value::Null);
    world.restart().await;
    assert_eq!(world.requests().len(), 1);

    // 停止の記録より先に Host が落ちた場合も、停止を求めた印で断る。
    let mark = json!({"stopped": {"cause": "host_restart", "at": Utc::now()}});
    world
        .state
        .sessions
        .merge_interaction_metadata(stopped.id, &mark)
        .await
        .unwrap();
    world.assert_not_resumed(stopped.id, 1).await;
}

#[tokio::test]
async fn gives_up_after_two_resumes_in_a_row() {
    let world = World::new();
    world.script.hang_resume.store(true, Ordering::SeqCst);
    world.send("boss", "hang").await;
    for expected in [2, 3] {
        world.interrupt().await;
        world.restart().await;
        assert_eq!(world.requests().len(), expected);
    }
    let second = world.interrupt().await;
    world.assert_not_resumed(second.id, 3).await;
}

#[tokio::test]
async fn the_owners_send_wins_over_a_pending_resume() {
    let world = World::new();
    world.send("boss", "hang").await;
    let stopped = world.interrupt().await;
    plan_resumes(&world.state).await;
    world.send("boss", "never mind, do this").await;
    world.settled().await;
    recover(world.state.clone()).await;
    assert_eq!(world.requests().len(), 2);
    assert_eq!(
        world.row(stopped.id).await.metadata[meta::AUTO_RESUME],
        "skipped"
    );
}

#[tokio::test]
async fn nothing_resumes_while_the_setting_is_off() {
    let world = World::new();
    world.send("boss", "hang").await;
    let stopped = world.interrupt().await;
    world
        .state
        .config
        .write()
        .await
        .set_resume_after_restart(Some(false));
    world.assert_not_resumed(stopped.id, 1).await;
}

#[tokio::test]
async fn a_connection_without_a_reopenable_session_stays_failed() {
    for (model, text) in [("flat", "hang"), ("boss", "silent")] {
        let world = World::new();
        world.send(model, text).await;
        until(async || world.latest().await.metadata["rewind_target"].is_object()).await;
        world.state.turns.cancel_all_for_update();
        let stopped = world.settled().await;
        assert_eq!(
            stopped.metadata[meta::RESUME_SESSION],
            Value::Null,
            "{model}"
        );
        world.assert_not_resumed(stopped.id, 1).await;
    }
}

#[tokio::test]
async fn a_turn_interrupted_more_than_an_hour_ago_stays_failed() {
    let world = World::new();
    world.send("boss", "hang").await;
    let stopped = world.interrupt().await;
    let old = Utc::now() - chrono::Duration::minutes(61);
    let mark = json!({"stopped": {"cause": "host_restart", "at": old}});
    world
        .state
        .sessions
        .merge_interaction_metadata(stopped.id, &mark)
        .await
        .unwrap();
    world.assert_not_resumed(stopped.id, 1).await;
}

#[tokio::test]
async fn pending_notices_ride_on_the_one_resume_turn() {
    let world = World::new();
    world.send("boss", "hang").await;
    world.interrupt().await;
    plan_resumes(&world.state).await;
    world.state.delegation.notify(
        ADMIN_OWNER,
        KEY,
        Notice {
            kind: Default::default(),
            task_id: "task-1".into(),
            label: "writer".into(),
            conversation_id: "child".into(),
            status: TaskStatus::Completed,
            text: "child result".into(),
            earlier_text_omitted: false,
            error: None,
            worktree: None,
            wake: true,
        },
    );
    assert!(
        world
            .state
            .delegation
            .try_wake(&world.state, ADMIN_OWNER, KEY)
            .is_none(),
        "the notice does not wake the parent on its own"
    );
    recover(world.state.clone()).await;
    let row = world.settled().await;
    let requests = world.requests();
    assert_eq!(requests.len(), 2);
    let sent = text_of(&requests[1]);
    assert!(sent.contains("child result") && sent.contains("<restart-notification>"));
    assert_eq!(row.metadata[meta::NOTICES][0]["task_id"], "task-1");
}

#[tokio::test]
async fn a_resume_sent_just_before_a_crash_is_not_sent_again() {
    let world = World::new();
    world.send("boss", "hang").await;
    let stopped = world.interrupt().await;
    // 再開の行は記録されたが、元の行に済みの印を付ける前に落ちた。
    let mut sent = stopped.clone();
    sent.id = 0;
    sent.request_id = "resume".into();
    sent.received_at = Utc::now();
    sent.metadata = json!({"turn_origin": "resume", "resumed_from": stopped.id});
    world.state.sessions.record_received(sent).await.unwrap();
    plan_resumes(&world.state).await;
    recover(world.state.clone()).await;
    assert_eq!(world.requests().len(), 1);
    assert_eq!(
        world.row(stopped.id).await.metadata[meta::AUTO_RESUME],
        "done"
    );
}

#[tokio::test(start_paused = true)]
async fn a_child_that_does_not_reconnect_leaves_the_turn_failed() {
    let world = World::new();
    let mut config = world.state.config.write().await;
    let mut far = config.aliases["boss"].clone();
    far.place = kotoyose_domain::Placement::Child("worker".into());
    config.aliases.insert("far".into(), far);
    drop(config);
    let id = world
        .state
        .sessions
        .record_received(InteractionRecord {
            api_key_name: Some(ADMIN_OWNER.into()),
            conversation_key: Some(KEY.into()),
            received_at: Utc::now(),
            model: "far".into(),
            metadata: json!({
                "turn_settings": {"model": "far", "approvals": false},
                "restart_resumable": true,
                "resume_session": "sess-1",
                "stopped": {"cause": "host_restart", "at": Utc::now()},
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    world
        .state
        .sessions
        .record_failed(id, RESTART_REASON)
        .await
        .unwrap();
    plan_resumes(&world.state).await;
    assert!(world.state.delegation.resume_pending(KEY));
    let started = tokio::time::Instant::now();
    recover(world.state.clone()).await;
    assert!(started.elapsed() >= Duration::from_secs(10 * 60));
    assert!(world.requests().is_empty());
    assert_eq!(world.row(id).await.metadata[meta::AUTO_RESUME], "skipped");
}

#[tokio::test]
async fn deleting_the_conversation_wins_over_a_pending_resume() {
    let world = World::new();
    world.send("boss", "hang").await;
    world.interrupt().await;
    plan_resumes(&world.state).await;
    let response = build_router(world.state.clone())
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("http://localhost/admin/sessions/{KEY}"))
                .header("origin", "http://localhost")
                .header("x-kotoyose-admin", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 204);
    assert!(!world.state.delegation.resume_pending(KEY));
    recover(world.state.clone()).await;
    assert_eq!(world.requests().len(), 1);
}

#[tokio::test]
async fn at_most_two_resumes_start_at_once() {
    let world = World::new();
    let keys = ["one", "two", "three"];
    for key in keys {
        world.send_to(key, "boss", "hang").await;
    }
    until(async || {
        let mut saved = 0;
        for key in keys {
            let row = world
                .state
                .sessions
                .latest_parent_turn(ADMIN_OWNER, key)
                .await
                .unwrap()
                .unwrap();
            saved += usize::from(row.metadata[meta::RESUME_SESSION] == "sess-1");
        }
        saved == keys.len()
    })
    .await;
    assert_eq!(world.state.turns.cancel_all_for_update(), keys.len());
    until(async || {
        keys.iter()
            .all(|key| world.state.turns.reserve(ADMIN_OWNER, key).is_ok())
    })
    .await;
    world.script.mute_resume.store(true, Ordering::SeqCst);
    plan_resumes(&world.state).await;
    let recovery = tokio::spawn(recover(world.state.clone()));
    until(async || world.requests().len() == keys.len() + 2).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(world.requests().len(), keys.len() + 2);
    recovery.abort();
}
