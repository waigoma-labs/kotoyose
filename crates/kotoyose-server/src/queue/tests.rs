//! 追加メッセージのキュー: API・まとめて送る流れ・保留・turn の終わりと追加の競合。
//! 偽の driver で実際の `settle` / `flush` を通す。PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL の使い捨て DB だけ。
use super::{
    Mode, Outcome, api::PostBody, api::add, flush, runtime::QueueRuntime, settled_between,
};
use crate::{
    ADMIN_OWNER, AdminAuthConfig, AppState, build_router,
    delegation::{Notice, TaskStatus},
    routes::chat_turn::{StartFailure, TurnOrigin, TurnStart, start_turn, try_start_turn},
    turns::LiveTurn,
};
use async_trait::async_trait;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use kotoyose_domain::{ConfigV2, TurnEvent};
use kotoyose_protocol::MessageContent;
use kotoyose_runtime::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
use kotoyose_storage::{
    InteractionListFilter, QueueSnapshot, SessionSettingsPatch, StorageError, StoragePool,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;
use tower::ServiceExt;

mod steer;

const YAML: &str = "
version: 2
connections:
  local: {driver: openai, on: local, auth: {kind: local_llm, base_url: 'http://localhost:9'}}
aliases:
  boss: {connection: local, model: m}
";

/// 先頭の語で振る舞いを選ぶ偽の driver。見た入力は記録する。
#[derive(Default)]
struct Script {
    seen: Mutex<Vec<TurnRequest>>,
    /// `gate` の turn がここで待つ。
    gate: Arc<Notify>,
}

fn text_of(request: &TurnRequest) -> String {
    match &request.messages.last().expect("a message").content {
        MessageContent::Text(text) => text.clone(),
        MessageContent::Parts(parts) => format!("{parts:?}"),
    }
}

fn done() -> TurnEvent {
    TurnEvent::Done {
        runtime_session_id: None,
        finish_reason: "stop".into(),
    }
}

fn error(code: &str) -> TurnEvent {
    TurnEvent::Error {
        code: code.into(),
        message: "scripted".into(),
        retryable: false,
    }
}

#[async_trait]
impl AgentDriver for Script {
    async fn run_turn(&self, request: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let task = text_of(&request);
        self.seen.lock().unwrap().push(request);
        let gate = self.gate.clone();
        Ok(Box::pin(async_stream::stream! {
            let word = task.split_whitespace().next().unwrap_or_default().to_owned();
            match word.as_str() {
                "gate" => {
                    gate.notified().await;
                    yield TurnEvent::TextDelta { text: "released".into(), block: None };
                    yield done();
                }
                "hang" => futures_util::future::pending::<()>().await,
                // 開けるまで待ち、そのあと決まった終わり方をする。
                "gatefail" | "gatetimeout" | "gaterefused" => {
                    gate.notified().await;
                    match word.as_str() {
                        "gatefail" => yield error("internal"),
                        "gatetimeout" => yield error("timeout"),
                        _ => {
                            let refused = RuntimeError::ToolRefused("rm (execute)".into());
                            yield refused.event_with_message(refused.to_string());
                        }
                    }
                }
                "fail" => yield error("internal"),
                "timeout" => yield error("timeout"),
                "refused" => {
                    let refused = RuntimeError::ToolRefused("rm (execute)".into());
                    yield refused.event_with_message(refused.to_string());
                }
                _ => {
                    yield TurnEvent::TextDelta { text: format!("ok:{task}"), block: None };
                    yield done();
                }
            }
        }))
    }
}

impl Script {
    fn requests(&self) -> Vec<TurnRequest> {
        self.seen.lock().unwrap().clone()
    }
}

struct World {
    state: Arc<AppState>,
    script: Arc<Script>,
    key: String,
}

impl World {
    fn new() -> Self {
        Self::on(StoragePool::memory(), format!("q-{}", uuid::Uuid::new_v4()))
    }

    fn on(pool: StoragePool, key: String) -> Self {
        let script = Arc::new(Script::default());
        let drivers: HashMap<String, Arc<dyn AgentDriver>> =
            HashMap::from([("local".into(), script.clone() as Arc<dyn AgentDriver>)]);
        let state = AppState::with_drivers(
            ConfigV2::from_yaml_str(YAML).unwrap(),
            None,
            pool,
            AdminAuthConfig::new("admin", None),
            None,
            drivers,
        );
        crate::queue::install_release_hook(&state);
        Self { state, script, key }
    }

    /// 親の turn を始め、driver が入力を受け取るまで待つ (取り消しが driver の起動より先に着かないように)。
    /// `first` が先頭の語で台本を選ぶ。
    async fn start(&self, first: &str) -> Arc<LiveTurn> {
        let seen = self.script.requests().len();
        let turn = start_turn(
            self.state.clone(),
            self.turn_start(first, TurnOrigin::Direct),
        )
        .await
        .unwrap();
        until(|| self.script.requests().len() > seen).await;
        turn
    }

    fn turn_start(&self, text: &str, origin: TurnOrigin) -> TurnStart {
        TurnStart {
            policy: None,
            owner: ADMIN_OWNER.into(),
            conversation_key: self.key.clone(),
            body: serde_json::from_value(json!({
                "model": "boss", "stream": true,
                "messages": [{"role": "user", "content": text}],
            }))
            .unwrap(),
            approvals: false,
            origin,
            default_timeout_seconds: None,
        }
    }

    fn body(&self, text: &str) -> Value {
        json!({
            "content": text,
            "settings": {"model": "boss", "selection": null, "reasoning_effort": null,
                         "cwd": null, "approvals": false},
        })
    }

    /// API を通す。`(status, body)`。
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("http://localhost{path}"))
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1");
        let body = match body {
            Some(body) => {
                request = request.header("content-type", "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let response = build_router(self.state.clone())
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn url(&self, suffix: &str) -> String {
        format!("/admin/chat/queue/{}{suffix}", self.key)
    }

    async fn queue(&self, text: &str) -> (u16, Value) {
        self.call("POST", &self.url(""), Some(self.body(text)))
            .await
    }

    async fn snapshot(&self) -> QueueSnapshot {
        self.state.sessions.queue_snapshot(&self.key).await.unwrap()
    }

    /// 会話が空き、決着待ちも無くなるまで待つ。
    async fn quiet(&self) {
        until(|| {
            !self.state.turns.is_reserved(ADMIN_OWNER, &self.key)
                && !self.state.queue.is_settling(&self.key)
        })
        .await;
    }

    /// 完了した行の metadata を古い順に。
    async fn parent_rows(&self) -> Vec<Value> {
        let filter = InteractionListFilter {
            owners: vec![ADMIN_OWNER.into()],
            conversation_key: Some(self.key.clone()),
            ..Default::default()
        };
        let (rows, _) = self
            .state
            .sessions
            .list_paginated(&filter, 100, 0)
            .await
            .unwrap();
        rows.into_iter().rev().map(|row| row.metadata).collect()
    }

    /// 台本の driver に届いた、先頭の語ごとの入力。
    fn inputs(&self) -> Vec<String> {
        self.script.requests().iter().map(text_of).collect()
    }
}

async fn until(mut condition: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the condition was never met");
}

fn held_reason(snapshot: &QueueSnapshot) -> Option<&str> {
    snapshot.hold.as_ref().map(|hold| hold.reason.as_str())
}

/// `hold_on_startup` は共有の DB の全会話に効くので、それを試す 1 件だけは他と同時に走らせない。
static GLOBAL: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// 同じ試験を、メモリと (あれば) PostgreSQL の両方で回す。
async fn each_backend(test: impl AsyncFn(World)) {
    let _shared = GLOBAL.read().await;
    run_backends(test).await;
}

async fn each_backend_alone(test: impl AsyncFn(World)) {
    let _exclusive = GLOBAL.write().await;
    run_backends(test).await;
}

async fn run_backends(test: impl AsyncFn(World)) {
    test(World::new()).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = StoragePool::connect(Some(&url)).await.unwrap();
        let world = World::on(pool.clone(), format!("q-pg-{}", uuid::Uuid::new_v4()));
        let key = world.key.clone();
        test(world).await;
        let pool = pool.pg_pool().unwrap();
        for table in ["session_queued_messages", "session_queue_state"] {
            sqlx::query(&format!(
                "DELETE FROM kotoyose.{table} WHERE conversation_key=$1"
            ))
            .bind(&key)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query("DELETE FROM kotoyose.interactions WHERE conversation_key=$1")
            .bind(&key)
            .execute(&pool)
            .await
            .unwrap();
    }
}

// ---- 追加 ----

#[tokio::test]
async fn adding_to_an_idle_conversation_is_refused_and_stores_nothing() {
    each_backend(async |world| {
        let (status, body) = world.queue("hello").await;
        assert_eq!(status, 409);
        assert_eq!(body["error"]["code"], "idle");
        assert!(world.snapshot().await.items.is_empty());
    })
    .await;
}

#[tokio::test]
async fn messages_added_while_running_are_listed_edited_and_removed() {
    each_backend(async |world| {
        let turn = world.start("hang").await;
        let (status, first) = world.queue("first").await;
        assert_eq!(status, 201);
        assert_eq!(first["flushed"], false);
        assert_eq!(first["item"]["text"], "first");
        assert_eq!(first["item"]["images"], 0);
        let first_id = first["item"]["id"].as_i64().unwrap();
        let (_, second) = world.queue("second").await;
        let second_id = second["item"]["id"].as_i64().unwrap();

        let (status, listed) = world.call("GET", &world.url(""), None).await;
        assert_eq!(status, 200);
        assert_eq!(listed["items"].as_array().unwrap().len(), 2);
        assert_eq!(listed["items"][0]["text"], "first");
        assert_eq!(listed["held"], Value::Null);
        assert_eq!(listed["idle"], false);
        assert_eq!(
            listed["limits"],
            json!({"max_items": 20, "max_bytes": 8_388_608})
        );

        let (status, edited) = world
            .call(
                "PATCH",
                &world.url(&format!("/{first_id}")),
                Some(json!({"text": "first, edited"})),
            )
            .await;
        assert_eq!(status, 200);
        assert_eq!(edited["item"]["text"], "first, edited");
        assert!(edited["item"]["edited_at"].is_string());
        let (status, _) = world
            .call("PATCH", &world.url("/999999"), Some(json!({"text": "x"})))
            .await;
        assert_eq!(status, 404);
        let (status, empty) = world
            .call(
                "PATCH",
                &world.url(&format!("/{first_id}")),
                Some(json!({"text": "  "})),
            )
            .await;
        assert_eq!(status, 422, "{empty}");

        let (status, after) = world
            .call("DELETE", &world.url(&format!("/{second_id}")), None)
            .await;
        assert_eq!(status, 200);
        assert_eq!(after["queue"]["items"].as_array().unwrap().len(), 1);
        let (status, _) = world
            .call("DELETE", &world.url(&format!("/{second_id}")), None)
            .await;
        assert_eq!(status, 404);
        let (_, cleared) = world.call("DELETE", &world.url(""), None).await;
        assert_eq!(cleared["deleted"], 1);
        assert!(world.snapshot().await.items.is_empty());

        // 実行中のものは取り消すだけで、送られない。
        assert!(world.state.turns.cancel(&turn.turn_id));
        world.quiet().await;
        assert_eq!(world.inputs(), ["hang"]);
    })
    .await;
}

#[tokio::test]
async fn the_api_checks_csrf_and_the_conversation_key_is_one_segment() {
    let world = World::new();
    let _running = world.start("hang").await;
    let request = Request::builder()
        .method("POST")
        .uri(format!("http://localhost{}", world.url("")))
        .header("content-type", "application/json")
        .body(Body::from(world.body("x").to_string()))
        .unwrap();
    let response = build_router(world.state.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 403);
    assert!(world.snapshot().await.items.is_empty());

    // スラッシュを含むキーは %2F で 1 区画にして送る。
    let mut slashed = World::new();
    slashed.key = "team:project/thread".into();
    let _running = slashed.start("hang").await;
    let (status, _) = slashed
        .call(
            "POST",
            "/admin/chat/queue/team:project%2Fthread",
            Some(slashed.body("x")),
        )
        .await;
    assert_eq!(status, 201);
    assert_eq!(slashed.snapshot().await.items.len(), 1);
}

#[tokio::test]
async fn the_queue_is_limited_to_20_messages_and_8_mib() {
    each_backend(async |world| {
        let _running = world.start("hang").await;
        for index in 0..20 {
            let (status, _) = world.queue(&format!("m{index}")).await;
            assert_eq!(status, 201);
        }
        let (status, body) = world.queue("one too many").await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (409, &json!("queue_full"))
        );
        world.call("DELETE", &world.url(""), None).await;

        let big = "x".repeat(5 * 1024 * 1024);
        assert_eq!(world.queue(&big).await.0, 201);
        let (status, body) = world.queue(&big).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (413, &json!("queue_too_large"))
        );
        assert_eq!(world.snapshot().await.items.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn images_are_kept_in_order_but_not_returned_and_limited_to_20() {
    each_backend(async |world| {
        let _running = world.start("hang").await;
        let image = |n: u32| json!({"type": "image_url", "image_url": {"url": format!("https://example.com/{n}.png")}});
        let body = |parts: Vec<Value>| json!({"content": parts, "settings": world.body("")["settings"]});
        let (status, added) = world
            .call(
                "POST",
                &world.url(""),
                Some(body(vec![json!({"type": "text", "text": "look"}), image(1), image(2)])),
            )
            .await;
        assert_eq!(status, 201, "{added}");
        assert_eq!(added["item"]["images"], 2);
        assert_eq!(added["item"]["text"], "look");
        assert!(!added.to_string().contains("example.com"));
        // 全体で 20 枚まで。
        let many: Vec<Value> = (0..19).map(image).collect();
        let (status, refused) = world.call("POST", &world.url(""), Some(body(many))).await;
        assert_eq!((status, &refused["error"]["code"]), (422, &json!("too_many_images")));
        // 画像だけの追加は受け、空は受けない。
        assert_eq!(world.call("POST", &world.url(""), Some(body(vec![image(3)]))).await.0, 201);
        let (status, _) = world.call("POST", &world.url(""), Some(body(vec![]))).await;
        assert_eq!(status, 422);
        // 編集は本文だけで、画像は残る。
        let id = added["item"]["id"].as_i64().unwrap();
        let (_, edited) = world
            .call("PATCH", &world.url(&format!("/{id}")), Some(json!({"text": "again"})))
            .await;
        assert_eq!(edited["item"]["images"], 2);
        assert_eq!(edited["item"]["text"], "again");
    })
    .await;
}

// ---- まとめて送る ----

#[tokio::test]
async fn queued_messages_are_sent_once_as_one_turn_after_a_completed_turn() {
    each_backend(async |world| {
        let turn = world.start("gate").await;
        world.queue("first").await;
        world.queue("second").await;
        world.queue("third").await;
        world.script.gate.notify_one();
        turn.wait_end().await;
        world.quiet().await;

        // 2 回目の turn が 1 回だけ、空行でつないだ 1 つの user メッセージで送られた。
        assert_eq!(world.inputs(), ["gate", "first\n\nsecond\n\nthird"]);
        assert!(world.snapshot().await.items.is_empty());
        let rows = world.parent_rows().await;
        assert_eq!(rows.len(), 2);
        let queued: Vec<_> = rows
            .iter()
            .filter(|row| row.get("queued").is_some())
            .collect();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0]["queued"], 3);
        // 通常のユーザー送信と同じ: 起床ではなく、連続回数も持たない。
        assert!(queued[0].get("turn_origin").is_none());
        assert!(queued[0].get("wake_chain").is_none());
        // 通常の turn には印が付かない。
        assert_eq!(
            rows.iter()
                .filter(|row| row.get("queued").is_none())
                .count(),
            1
        );
    })
    .await;
}

#[tokio::test]
async fn the_last_messages_settings_are_used_for_the_merged_turn() {
    each_backend(async |world| {
        let turn = world.start("gate").await;
        world.queue("first").await;
        let with_effort = json!({
            "content": "second",
            "settings": {"model": "boss", "selection": null, "reasoning_effort": "high",
                         "cwd": null, "approvals": false},
        });
        world.call("POST", &world.url(""), Some(with_effort)).await;
        world.script.gate.notify_one();
        turn.wait_end().await;
        world.quiet().await;
        let requests = world.script.requests();
        assert_eq!(requests[1].reasoning_effort.as_deref(), Some("high"));
        assert_eq!(requests[0].reasoning_effort, None);
    })
    .await;
}

#[tokio::test]
async fn a_child_notice_is_prepended_to_the_queued_turn_and_no_wake_turn_runs() {
    each_backend(async |world| {
        let turn = world.start("gate").await;
        world.queue("queued text").await;
        // 親の実行中に子が終わった。
        world.state.delegation.notify(
            ADMIN_OWNER,
            &world.key,
            Notice {
                kind: Default::default(),
                task_id: "task-1".into(),
                label: "worker".into(),
                conversation_id: "child".into(),
                status: TaskStatus::Completed,
                text: "child result".into(),
                error: None,
                worktree: None,
                wake: true,
            },
        );
        world.script.gate.notify_one();
        turn.wait_end().await;
        world.quiet().await;
        let inputs = world.inputs();
        assert_eq!(
            inputs.len(),
            2,
            "the queue goes first, so no wake turn: {inputs:?}"
        );
        assert!(inputs[1].starts_with("<agent-notification>"));
        assert!(inputs[1].contains("child result"));
        assert!(inputs[1].ends_with("queued text"));
        assert!(
            world
                .state
                .delegation
                .is_held(ADMIN_OWNER, &world.key)
                .not()
        );
    })
    .await;
}

trait Not {
    fn not(self) -> bool;
}
impl Not for bool {
    fn not(self) -> bool {
        !self
    }
}

// ---- 保留 ----

/// 実行中に 1 件積み、`end` で turn を終わらせて、決着まで待つ。
async fn queue_then_end(world: &World, first: &str, end: impl AsyncFnOnce(&World, &Arc<LiveTurn>)) {
    let turn = world.start(first).await;
    assert_eq!(world.queue("kept").await.0, 201);
    end(world, &turn).await;
    turn.wait_end().await;
    world.quiet().await;
}

async fn open_gate(world: &World, _turn: &Arc<LiveTurn>) {
    world.script.gate.notify_one();
}

async fn stop(world: &World, turn: &Arc<LiveTurn>) {
    assert!(world.state.turns.cancel(&turn.turn_id));
}

#[tokio::test]
async fn a_turn_that_does_not_complete_holds_the_queue_with_its_reason() {
    for (first, reason) in [
        ("gatefail", "failed"),
        ("gatetimeout", "timeout"),
        ("gaterefused", "approval_denied"),
    ] {
        each_backend(async |world| {
            queue_then_end(&world, first, open_gate).await;
            let snapshot = world.snapshot().await;
            assert_eq!(held_reason(&snapshot), Some(reason), "{first}");
            assert_eq!(snapshot.items.len(), 1);
            assert_eq!(world.inputs(), [first], "nothing was sent after {first}");
        })
        .await;
    }
    // 停止 (取り消し) は `stopped`。
    each_backend(async |world| {
        queue_then_end(&world, "gate", stop).await;
        assert_eq!(held_reason(&world.snapshot().await), Some("stopped"));
        assert_eq!(world.inputs(), ["gate"]);
    })
    .await;
}

#[tokio::test]
async fn a_host_update_cancel_holds_the_queue_as_host_restart() {
    each_backend(async |world| {
        queue_then_end(&world, "gate", async |world, _turn| {
            world.state.turns.cancel_all_for_update();
        })
        .await;
        assert_eq!(held_reason(&world.snapshot().await), Some("host_restart"));
    })
    .await;
}

#[tokio::test]
async fn adding_after_a_failed_turn_ended_holds_it_instead_of_sending() {
    // 確認の後・挿入の前に、turn が失敗して決着まで済む。挿入した追加は保留になる (失敗の後に勝手に流れない)。
    for (first, reason) in [("hang", "stopped")] {
        each_backend(async |world| {
            let turn = world.start(first).await;
            let state = world.state.clone();
            let key = world.key.clone();
            let end = async {
                assert!(state.turns.cancel(&turn.turn_id));
                turn.wait_end().await;
                until(|| {
                    !state.turns.is_reserved(ADMIN_OWNER, &key) && !state.queue.is_settling(&key)
                })
                .await;
            };
            let body = PostBody {
                content: json!("late"),
                settings: world.body("")["settings"].clone(),
            };
            let response = add(&world.state, &world.key, body, end).await.unwrap();
            assert_eq!(response.status().as_u16(), 201);
            let snapshot = world.snapshot().await;
            assert_eq!(held_reason(&snapshot), Some(reason));
            assert_eq!(snapshot.items.len(), 1);
            assert_eq!(world.inputs(), [first], "nothing was sent");
        })
        .await;
    }
}

#[tokio::test]
async fn the_conversation_reasons_cover_every_failure_kind() {
    // 台本が即座に終わる turn の結末を、`outcome_of` が理由コードへ直す。
    for (first, expected) in [
        ("fail", "failed"),
        ("timeout", "timeout"),
        ("refused", "approval_denied"),
    ] {
        let world = World::new();
        let turn = world.start(first).await;
        let (status, _) = turn.wait_terminal().await;
        let outcome = super::outcome_of(status, &turn);
        assert_eq!(outcome, Outcome::Held(expected_reason(expected)), "{first}");
    }
}

fn expected_reason(code: &str) -> &'static str {
    match code {
        "failed" => super::reason::FAILED,
        "timeout" => super::reason::TIMEOUT,
        "approval_denied" => super::reason::APPROVAL_DENIED,
        other => panic!("unknown {other}"),
    }
}

// ---- 競合 ----

#[tokio::test]
async fn adding_before_the_turn_ends_is_sent_by_that_turns_settle() {
    each_backend(async |world| {
        let turn = world.start("gate").await;
        assert_eq!(world.queue("early").await.0, 201);
        world.script.gate.notify_one();
        turn.wait_end().await;
        world.quiet().await;
        assert_eq!(world.inputs(), ["gate", "early"]);
        assert!(world.snapshot().await.items.is_empty());
    })
    .await;
}

#[tokio::test]
async fn adding_after_the_turn_and_its_settle_ended_is_sent_by_the_add_itself() {
    each_backend(async |world| {
        let turn = world.start("gate").await;
        let state = world.state.clone();
        let key = world.key.clone();
        let script = world.script.clone();
        // 「実行中」の確認を通った後で、turn が完了して決着まで済んでから挿入される。
        let end = async {
            script.gate.notify_one();
            turn.wait_end().await;
            until(|| !state.turns.is_reserved(ADMIN_OWNER, &key) && !state.queue.is_settling(&key))
                .await;
        };
        let body = PostBody {
            content: json!("late"),
            settings: world.body("")["settings"].clone(),
        };
        let response = add(&world.state, &world.key, body, end).await.unwrap();
        assert_eq!(response.status().as_u16(), 201);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let added: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(added["flushed"], true);
        world.quiet().await;
        assert_eq!(world.inputs(), ["gate", "late"]);
        assert!(world.snapshot().await.items.is_empty());
    })
    .await;
}

#[tokio::test]
async fn adding_between_the_settle_flush_and_its_release_is_caught_by_the_second_pass() {
    each_backend(async |world| {
        // 親 turn が無い状態で決着だけを動かし、最初の反映の後・目印を外す前に挿入する。
        let guard = world.state.queue.begin(ADMIN_OWNER, &world.key);
        let state = world.state.clone();
        let key = world.key.clone();
        let settings = world.body("")["settings"].clone();
        let insert = async {
            state
                .sessions
                .enqueue_message(&key, &json!("between"), &settings, super::LIMITS)
                .await
                .unwrap();
        };
        let started =
            settled_between(&world.state, &world.key, guard, Outcome::Completed, insert).await;
        assert!(started, "the second pass sends what the first pass missed");
        world.quiet().await;
        assert_eq!(world.inputs(), ["between"]);
    })
    .await;
}

#[tokio::test]
async fn two_flushes_at_once_send_the_queue_exactly_once() {
    each_backend(async |world| {
        let turn = world.start("hang").await;
        world.queue("only").await;
        assert!(world.state.turns.cancel(&turn.turn_id));
        turn.wait_end().await;
        world.quiet().await;
        assert_eq!(held_reason(&world.snapshot().await), Some("stopped"));
        // 利用者の操作が 2 つ同時に来ても、取り出しは 1 度だけ。
        let (a, b) = tokio::join!(
            flush(&world.state, &world.key, Mode::Manual).done(),
            flush(&world.state, &world.key, Mode::Manual).done()
        );
        let started = [&a, &b]
            .iter()
            .filter(|flush| ***flush == super::Flush::Started)
            .count();
        assert_eq!(started, 1, "{a:?} {b:?}");
        world.quiet().await;
        assert_eq!(world.inputs(), ["hang", "only"]);
        assert!(world.snapshot().await.items.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_busy_conversation_keeps_the_queue_untouched() {
    each_backend(async |world| {
        let turn = world.start("gate").await;
        world.queue("waits").await;
        let (status, body) = world.call("POST", &world.url("/send-now"), None).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (409, &json!("turn_in_progress"))
        );
        assert_eq!(world.snapshot().await.items.len(), 1);
        world.script.gate.notify_one();
        turn.wait_end().await;
        world.quiet().await;
        assert_eq!(world.inputs(), ["gate", "waits"]);
    })
    .await;
}

// ---- 保留の解除・再起動・送れないとき ----

#[tokio::test]
async fn send_now_releases_a_hold_and_discard_all_clears_it() {
    each_backend(async |world| {
        queue_then_end(&world, "gate", stop).await;
        let (_, listed) = world.call("GET", &world.url(""), None).await;
        assert_eq!(listed["held"]["reason"], "stopped");
        assert_eq!(listed["idle"], true);
        // 保留中も追加はできる (空いていれば 409 なので、実行中にする)。通常の送信はキューに触れない。
        let normal = world.start("normal").await;
        normal.wait_end().await;
        world.quiet().await;
        assert_eq!(
            world.snapshot().await.items.len(),
            1,
            "a normal send leaves the queue"
        );
        assert_eq!(held_reason(&world.snapshot().await), Some("stopped"));

        let (status, sent) = world.call("POST", &world.url("/send-now"), None).await;
        assert_eq!(status, 200, "{sent}");
        assert_eq!(sent["started"], true);
        world.quiet().await;
        assert_eq!(world.inputs(), ["gate", "normal", "kept"]);
        assert_eq!(world.snapshot().await, QueueSnapshot::default());
        let (status, body) = world.call("POST", &world.url("/send-now"), None).await;
        assert_eq!((status, &body["error"]["code"]), (409, &json!("empty")));
    })
    .await;
    each_backend(async |world| {
        queue_then_end(&world, "gate", stop).await;
        let (_, cleared) = world.call("DELETE", &world.url(""), None).await;
        assert_eq!(cleared["deleted"], 1);
        assert_eq!(cleared["queue"]["held"], Value::Null);
    })
    .await;
}

#[tokio::test]
async fn every_queue_left_over_is_held_at_startup_and_can_be_sent_by_hand() {
    each_backend_alone(async |world| {
        world
            .state
            .sessions
            .enqueue_message(
                &world.key,
                &json!("survivor"),
                &world.body("")["settings"],
                super::LIMITS,
            )
            .await
            .unwrap();
        // 保留でないキューを残したまま再起動した。
        assert_eq!(held_reason(&world.snapshot().await), None);
        super::hold_on_startup(&world.state).await.unwrap();
        assert_eq!(held_reason(&world.snapshot().await), Some("host_restart"));
        // 新しい turn が完了しても、自動では流れない。
        let turn = world.start("normal").await;
        turn.wait_end().await;
        world.quiet().await;
        assert_eq!(world.inputs(), ["normal"]);
        let (status, _) = world.call("POST", &world.url("/send-now"), None).await;
        assert_eq!(status, 200);
        world.quiet().await;
        assert_eq!(world.inputs(), ["normal", "survivor"]);
    })
    .await;
}

#[tokio::test]
async fn messages_that_cannot_be_started_come_back_held() {
    each_backend(async |world| {
        let turn = world.start("gate").await;
        let missing = json!({"content": "orphan",
            "settings": {"model": "no-such-alias", "approvals": false}});
        assert_eq!(
            world.call("POST", &world.url(""), Some(missing)).await.0,
            201
        );
        let id = world.snapshot().await.items[0].id;
        world.script.gate.notify_one();
        turn.wait_end().await;
        world.quiet().await;
        // 送れなかった分は元の id のまま戻り、保留になる。
        let snapshot = world.snapshot().await;
        assert_eq!(held_reason(&snapshot), Some("start_failed"));
        assert_eq!(snapshot.items.len(), 1);
        assert_eq!(snapshot.items[0].id, id);
        assert_eq!(world.inputs(), ["gate"]);
        // 手動の送信も同じ理由で失敗し、メッセージを失わない。
        let (status, body) = world.call("POST", &world.url("/send-now"), None).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (409, &json!("start_failed"))
        );
        assert_eq!(world.snapshot().await.items.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_queued_turn_counts_as_a_normal_user_turn() {
    // 出自は `Queued` だが、起床 (`turn_origin`) とは違い、子の turn でもない。
    let world = World::new();
    let turn = try_start_turn(
        world.state.clone(),
        world.turn_start("normal", TurnOrigin::Queued { count: 2 }),
    )
    .await
    .map_err(|failure| matches!(failure, StartFailure::Busy))
    .unwrap();
    turn.wait_end().await;
    world.quiet().await;
    assert_eq!(world.parent_rows().await[0]["queued"], 2);
    assert!(!TurnOrigin::Queued { count: 1 }.is_child());
}

#[tokio::test]
async fn the_running_queued_turn_reports_how_many_messages_it_carries() {
    // Console が流れた直後の turn に「N queued messages」を出すための値。履歴を読み直すのを待たない。
    let world = World::new();
    let turn = try_start_turn(
        world.state.clone(),
        world.turn_start("gate", TurnOrigin::Queued { count: 3 }),
    )
    .await
    .map_err(|failure| matches!(failure, StartFailure::Busy))
    .unwrap();
    let listed = world.state.turns.list(ADMIN_OWNER);
    assert_eq!(listed.len(), 1);
    assert_eq!(serde_json::to_value(&listed[0]).unwrap()["queued"], 3);
    world.script.gate.notify_one();
    turn.wait_end().await;
    world.quiet().await;
    // 通常の送信の項目には `queued` が無い。
    let plain = try_start_turn(
        world.state.clone(),
        world.turn_start("normal", TurnOrigin::Direct),
    )
    .await
    .map_err(|failure| matches!(failure, StartFailure::Busy))
    .unwrap();
    let listed = world.state.turns.list(ADMIN_OWNER);
    let last = serde_json::to_value(listed.last().unwrap()).unwrap();
    assert!(last.get("queued").is_none());
    plain.wait_end().await;
    world.quiet().await;
}

#[test]
fn the_runtime_forgets_a_guard_that_was_dropped_unfinished() {
    let runtime = QueueRuntime::default();
    let guard = runtime.begin(ADMIN_OWNER, "key");
    assert!(runtime.is_settling("key"));
    drop(guard);
    assert!(!runtime.is_settling("key"));
    let before = runtime.epoch();
    let guard = runtime.begin(ADMIN_OWNER, "key");
    guard.finish(Outcome::Held("failed"));
    assert!(!runtime.is_settling("key"));
    assert_eq!(
        runtime.settled_since("key", before),
        Some(Outcome::Held("failed"))
    );
    assert_eq!(runtime.settled_since("other", before), None);
}

// ---- レビュー指摘の修正 ----

fn raw_settings() -> Value {
    json!({"model": "boss", "selection": null, "reasoning_effort": null,
           "cwd": null, "approvals": false})
}

/// 溜まっている分を直接積む (実行中でなくてもよい)。
async fn enqueue_directly(world: &World, text: &str) {
    world
        .state
        .sessions
        .enqueue_message(&world.key, &json!(text), &raw_settings(), super::LIMITS)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_failed_turn_is_held_even_while_another_settle_is_still_open() {
    // 確認と挿入の間に turn が失敗して決着し、別の決着待ちがまだ残っている。決着待ちを先に見ると保留にされず、
    // 失敗の後に流れてしまう。
    each_backend(async |world| {
        let turn = world.start("gatefail").await;
        let other = world.state.queue.begin(ADMIN_OWNER, &world.key);
        let (state, key, script) = (world.state.clone(), world.key.clone(), world.script.clone());
        let end = async {
            script.gate.notify_one();
            turn.wait_end().await;
            until(|| {
                !state.turns.is_reserved(ADMIN_OWNER, &key) && state.queue.settling_count(&key) == 1
            })
            .await;
        };
        let body = PostBody {
            content: json!("late"),
            settings: raw_settings(),
        };
        assert_eq!(
            add(&world.state, &world.key, body, end)
                .await
                .unwrap()
                .status(),
            201
        );
        let snapshot = world.snapshot().await;
        assert_eq!(held_reason(&snapshot), Some("failed"));
        assert_eq!(snapshot.items.len(), 1);
        drop(other);
        world.quiet().await;
        assert_eq!(
            world.inputs(),
            ["gatefail"],
            "nothing was sent after the failure"
        );
    })
    .await;
}

#[tokio::test]
async fn a_reservation_without_a_settle_hands_the_queue_back_when_it_is_released() {
    // 起動前の失敗・launch の失敗・起床の見送り・会話の削除・復元の見送り・flush 自身の空の間は、決着待ちの目印を
    // 持たない予約。その間に挿入された分は、予約の解放で流れる。
    each_backend(async |world| {
        let lease = world.state.turns.reserve(ADMIN_OWNER, &world.key).unwrap();
        let (status, added) = world.queue("late").await;
        assert_eq!(status, 201);
        assert_eq!(added["flushed"], false);
        assert!(world.inputs().is_empty());
        drop(lease);
        until(|| world.inputs() == ["late"]).await;
        world.quiet().await;
        assert!(world.snapshot().await.items.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_automatic_flush_that_finds_the_conversation_busy_is_picked_up_on_release() {
    each_backend(async |world| {
        enqueue_directly(&world, "waiting").await;
        let lease = world.state.turns.reserve(ADMIN_OWNER, &world.key).unwrap();
        let busy = flush(&world.state, &world.key, Mode::Auto { settling: 0 })
            .done()
            .await;
        assert_eq!(busy, super::Flush::Busy);
        assert_eq!(
            world.snapshot().await.items.len(),
            1,
            "nothing was taken while busy"
        );
        drop(lease);
        until(|| world.inputs() == ["waiting"]).await;
        world.quiet().await;
        assert!(world.snapshot().await.items.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_user_operation_that_finds_the_conversation_busy_does_not_send_later() {
    each_backend(async |world| {
        enqueue_directly(&world, "kept").await;
        let lease = world.state.turns.reserve(ADMIN_OWNER, &world.key).unwrap();
        let busy = flush(&world.state, &world.key, Mode::Manual).done().await;
        assert_eq!(busy, super::Flush::Busy);
        drop(lease);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            world.inputs().is_empty(),
            "send-now must not turn into a later automatic send"
        );
        assert_eq!(world.snapshot().await.items.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn an_empty_queue_is_reported_without_taking_the_reservation_or_leaving_a_mark() {
    let world = World::new();
    let lease = world.state.turns.reserve(ADMIN_OWNER, &world.key).unwrap();
    let flushed = flush(&world.state, &world.key, Mode::Auto { settling: 0 })
        .done()
        .await;
    assert_eq!(
        flushed,
        super::Flush::Empty,
        "not Busy: the queue is checked before the reservation"
    );
    assert!(!world.state.queue.take_recheck(&world.key));
    drop(lease);
}

#[tokio::test]
async fn an_automatic_flush_waits_for_another_settle_but_ignores_its_own() {
    each_backend(async |world| {
        enqueue_directly(&world, "q").await;
        let other = world.state.queue.begin(ADMIN_OWNER, &world.key);
        let waiting = flush(&world.state, &world.key, Mode::Auto { settling: 0 })
            .done()
            .await;
        assert_eq!(waiting, super::Flush::Busy);
        assert_eq!(world.snapshot().await.items.len(), 1);
        assert!(
            !world.state.queue.take_recheck(&world.key),
            "the other settle will flush, no mark"
        );
        // 自分の分 (1) を数えない呼び出しは通る。
        let own = flush(&world.state, &world.key, Mode::Auto { settling: 1 })
            .done()
            .await;
        assert_eq!(own, super::Flush::Started);
        drop(other);
        world.quiet().await;
        assert_eq!(world.inputs(), ["q"]);
    })
    .await;
}

#[tokio::test]
async fn the_merged_turn_uses_the_conversations_current_settings_and_writes_nothing_back() {
    each_backend(async |world| {
        let turn = world.start("gate").await;
        // 積んだ時点の設定は model と effort だけが効く。
        let queued = json!({"content": "next", "settings": {
            "model": "boss", "approvals": false, "reasoning_effort": "high",
            "selection": {"approval": "full", "toolset": "old"}, "cwd": null}});
        assert_eq!(
            world.call("POST", &world.url(""), Some(queued)).await.0,
            201
        );
        // 積んだ後で、利用者が承認を厳しくした。
        world
            .state
            .sessions
            .patch_session_settings(
                &world.key,
                &SessionSettingsPatch {
                    approval: Some(Some("read-only".into())),
                    alias: Some(Some("saved-alias".into())),
                    reasoning_effort: Some(Some("low".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        world.script.gate.notify_one();
        turn.wait_end().await;
        world.quiet().await;
        let rows = world.parent_rows().await;
        let queued_turn = rows.iter().find(|row| row.get("queued").is_some()).unwrap();
        let used = &queued_turn["turn_settings"];
        assert_eq!(
            used["selection"],
            json!({"approval": "read-only"}),
            "{used}"
        );
        assert_eq!(
            used["reasoning_effort"], "high",
            "effort comes from the last message"
        );
        assert_eq!(used["model"], "boss");
        // 会話の保存値は、古い設定で書き戻されない。
        let saved = world
            .state
            .sessions
            .get_session_settings(&world.key)
            .await
            .unwrap();
        assert_eq!(saved.alias.as_deref(), Some("saved-alias"));
        assert_eq!(saved.approval.as_deref(), Some("read-only"));
        assert_eq!(saved.reasoning_effort.as_deref(), Some("low"));
    })
    .await;
}

#[test]
fn current_settings_take_everything_but_the_model_and_effort_from_the_saved_values() {
    use kotoyose_storage::SessionSettings;
    let last = super::TurnSettings {
        model: "adhoc".into(),
        selection: Some(json!({"model": "claude/x", "effort": "low"})),
        reasoning_effort: Some("low".into()),
        cwd: None,
        approvals: true,
    };
    let saved = SessionSettings {
        cwd: Some("/work".into()),
        toolset: Some("coding".into()),
        place: Some("host".into()),
        approval: Some("ask-all".into()),
        project: Some("proj".into()),
        connection: Some("conn".into()),
        reasoning_effort: Some("high".into()),
        ..Default::default()
    };
    let current = super::current_settings(&last, &saved);
    assert_eq!(
        current.selection,
        Some(
            json!({"model": "claude/x", "effort": "low", "toolset": "coding",
                    "place": "host", "approval": "ask-all", "project": "proj",
                    "connection": "conn"})
        )
    );
    assert_eq!(current.cwd.as_deref(), Some("/work"));
    assert_eq!(current.reasoning_effort.as_deref(), Some("low"));
    assert!(current.approvals);
    // 名前付き alias の会話では、保存した承認だけを重ねる。
    let named = super::TurnSettings {
        selection: None,
        ..last.clone()
    };
    assert_eq!(
        super::current_settings(&named, &saved).selection,
        Some(json!({"approval": "ask-all", "project": "proj"}))
    );
    assert_eq!(
        super::current_settings(&named, &SessionSettings::default()).selection,
        None
    );
}

#[tokio::test]
async fn stored_settings_are_normalized_counted_and_validated_on_edit() {
    each_backend(async |world| {
        let _running = world.start("hang").await;
        let (status, added) = world
            .call(
                "POST",
                &world.url(""),
                Some(json!({"content": "hello", "settings": {
                    "model": "boss", "approvals": false, "cwd": "/secret",
                    "selection": {"model": "claude/x", "toolset": "t", "approval": "full"}}})),
            )
            .await;
        assert_eq!(status, 201);
        let settings = &added["item"]["settings"];
        assert_eq!(
            *settings,
            json!({"model": "boss", "selection": {"model": "claude/x"},
                   "reasoning_effort": null, "cwd": null, "approvals": false})
        );
        let size = added["item"]["size_bytes"].as_i64().unwrap();
        assert_eq!(size, 7 + i64::try_from(settings.to_string().len()).unwrap());
        // 編集でも、空の model は通らず、正規形で保存される。
        let id = added["item"]["id"].as_i64().unwrap();
        let (status, _) = world
            .call(
                "PATCH",
                &world.url(&format!("/{id}")),
                Some(json!({"settings": {"model": " ", "approvals": false}})),
            )
            .await;
        assert_eq!(status, 422);
        let (status, patched) = world
            .call(
                "PATCH",
                &world.url(&format!("/{id}")),
                Some(json!({"settings": {"model": "other", "approvals": true, "cwd": "/x"}})),
            )
            .await;
        assert_eq!(status, 200);
        assert_eq!(patched["item"]["settings"]["cwd"], Value::Null);
        assert_eq!(patched["item"]["settings"]["model"], "other");
        // 不正な入力の文は、serde の文や値を返さない。
        let (status, refused) = world
            .call(
                "POST",
                &world.url(""),
                Some(json!({"content": {"secret-value": 1}, "settings": raw_settings()})),
            )
            .await;
        assert_eq!(status, 422);
        assert!(!refused.to_string().contains("secret-value"));
    })
    .await;
}

#[tokio::test]
async fn one_message_over_8_mib_is_refused() {
    each_backend(async |world| {
        let _running = world.start("hang").await;
        let (status, body) = world.queue(&"x".repeat(9 * 1024 * 1024)).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (413, &json!("queue_too_large"))
        );
        assert!(world.snapshot().await.items.is_empty());
    })
    .await;
}

#[tokio::test]
async fn editing_replaces_only_the_typed_text_and_keeps_attachments() {
    each_backend(async |world| {
        let turn = world.start("gate").await;
        let attached = "<attached_file name=\"a.txt\">\nfile body\n</attached_file>";
        let (_, added) = world.queue(&format!("{attached}\n\nfirst question")).await;
        assert_eq!(added["item"]["text"], "first question");
        assert_eq!(added["item"]["attachments"], 1);
        assert!(
            !added.to_string().contains("file body"),
            "attachments are returned as a count"
        );
        let id = added["item"]["id"].as_i64().unwrap();
        let (status, edited) = world
            .call(
                "PATCH",
                &world.url(&format!("/{id}")),
                Some(json!({"text": "second question"})),
            )
            .await;
        assert_eq!(status, 200);
        assert_eq!(edited["item"]["text"], "second question");
        assert_eq!(edited["item"]["attachments"], 1);
        world.script.gate.notify_one();
        turn.wait_end().await;
        world.quiet().await;
        assert_eq!(world.inputs()[1], format!("{attached}\n\nsecond question"));
    })
    .await;
}

#[tokio::test]
async fn a_wake_and_a_flush_racing_deliver_the_notice_and_the_queue_exactly_once() {
    each_backend(async |world| {
        // 起床には直前の親 turn の設定が要る。
        let first = world.start("normal").await;
        first.wait_end().await;
        world.quiet().await;
        enqueue_directly(&world, "queued-text").await;
        world.state.delegation.notify(
            ADMIN_OWNER,
            &world.key,
            Notice {
                kind: Default::default(),
                task_id: "race-task".into(),
                label: "worker".into(),
                conversation_id: "child".into(),
                status: TaskStatus::Completed,
                text: "child result".into(),
                error: None,
                worktree: None,
                wake: true,
            },
        );
        let flushing = flush(&world.state, &world.key, Mode::Auto { settling: 0 });
        let wake = world
            .state
            .delegation
            .try_wake(&world.state, ADMIN_OWNER, &world.key);
        flushing.done().await;
        if let Some(wake) = wake {
            wake.await.unwrap();
        }
        until(|| {
            world.notice_delivered()
                && world
                    .inputs()
                    .iter()
                    .any(|input| input.ends_with("queued-text"))
        })
        .await;
        world.quiet().await;
        let inputs = world.inputs();
        assert_eq!(
            inputs
                .iter()
                .filter(|input| input.contains("child result"))
                .count(),
            1,
            "{inputs:?}"
        );
        assert_eq!(
            inputs
                .iter()
                .filter(|input| input.ends_with("queued-text"))
                .count(),
            1,
            "{inputs:?}"
        );
        assert!(world.snapshot().await.items.is_empty());
    })
    .await;
}

impl World {
    /// 通知を含む入力がすでに driver に届いたか。
    fn notice_delivered(&self) -> bool {
        self.inputs()
            .iter()
            .any(|input| input.contains("child result"))
    }
}

#[tokio::test]
async fn messages_are_discarded_with_a_log_when_the_conversation_is_gone() {
    // 取り出した後に会話が消えた (または最初から無い) とき、孤児の行を戻さない。
    let world = World::new();
    world
        .state
        .sessions
        .enqueue_message(
            &world.key,
            &json!("orphan"),
            &json!({"model": "no-such-alias", "approvals": false}),
            super::LIMITS,
        )
        .await
        .unwrap();
    let failed = flush(&world.state, &world.key, Mode::Manual).done().await;
    assert_eq!(failed, super::Flush::Failed("start"));
    assert_eq!(world.snapshot().await, QueueSnapshot::default());
}

#[tokio::test]
async fn the_startup_hold_is_retried_up_to_three_times() {
    let calls = std::sync::atomic::AtomicU32::new(0);
    let failing = super::retry(3, Duration::ZERO, || {
        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        async { Err::<u64, _>(StorageError::Lock) }
    })
    .await;
    assert!(failing.is_err());
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    calls.store(0, std::sync::atomic::Ordering::SeqCst);
    let recovering = super::retry(3, Duration::ZERO, || {
        let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        async move {
            if n < 3 {
                Err(StorageError::Lock)
            } else {
                Ok(7u64)
            }
        }
    })
    .await;
    assert_eq!(recovering.unwrap(), 7);
}
