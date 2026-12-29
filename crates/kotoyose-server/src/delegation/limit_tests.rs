//! 利用制限で止まった turn の予定と再開。枠の値は `readings` に置き、時刻は `start_due` に渡して進める。
use super::*;
use crate::{
    AdminAuthConfig, build_router,
    delegation::plan_resumes,
    turn_start::{TurnOrigin, TurnStart, start_turn},
};
use async_trait::async_trait;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use kotoyose_domain::{ConfigV2, TurnEvent};
use kotoyose_protocol::MessageContent;
use kotoyose_runtime::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
use kotoyose_storage::StoragePool;
use std::sync::atomic::{AtomicBool, Ordering};
use tower::ServiceExt;

const YAML: &str = "version: 2
connections:
  sub: {driver: claude, data_policy: no_training, auth: {kind: api_key, env: PATH}}
  plain: {driver: openai, auth: {kind: local_llm, base_url: 'http://localhost:9'}}
aliases:
  boss: {connection: sub, model: m}
  flat: {connection: plain, model: m}
";
const KEY: &str = "limited";

/// `limited` の間、どの依頼も利用制限で止まる。
#[derive(Default)]
struct Script {
    seen: Mutex<Vec<TurnRequest>>,
    limited: AtomicBool,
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
        let report = request.session_restarted.clone();
        self.seen.lock().unwrap().push(request);
        let limited = self.limited.load(Ordering::SeqCst);
        Ok(Box::pin(async_stream::stream! {
            report.announce("sess-1");
            yield TurnEvent::ToolCall {
                id: "1".into(),
                name: "Bash".into(),
                kind: "execute".into(),
                title: "ls".into(),
                status: "running".into(),
                input: None,
            };
            if limited {
                yield TurnEvent::Error {
                    code: "rate_limited".into(),
                    message: "provider usage limit reached".into(),
                    retryable: true,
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
    starting: Starting,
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

fn hours(hours: i64) -> DateTime<Utc> {
    Utc::now() + TimeDelta::hours(hours)
}

impl World {
    fn new() -> Self {
        let script = Arc::new(Script::default());
        script.limited.store(true, Ordering::SeqCst);
        let drivers = ["sub", "plain"]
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
        Self {
            state,
            script,
            starting: Starting::default(),
        }
    }

    /// 接続 `sub` の枠は使い切っていて、`at` に戻る。
    async fn resets_at(&self, at: DateTime<Utc>) {
        let status = json!({"quota": [
            {"window": "5h", "used_percent": 100.0, "resets_at": at.to_rfc3339()},
        ]});
        self.state
            .delegation
            .limits
            .readings
            .lock()
            .await
            .insert("sub".into(), (Instant::now(), status));
    }

    async fn send(&self, key: &str, model: &str, origin: TurnOrigin) {
        start_turn(
            self.state.clone(),
            TurnStart {
                policy: None,
                owner: ADMIN_OWNER.into(),
                conversation_key: key.into(),
                body: serde_json::from_value(json!({
                    "model": model, "stream": true,
                    "messages": [{"role": "user", "content": "build it"}],
                }))
                .unwrap(),
                approvals: false,
                origin,
                default_timeout_seconds: None,
            },
        )
        .await
        .unwrap();
    }

    /// 1 通送り、止まった会話の予定が決まるまで待つ。
    async fn stop_at_limit(&self, key: &str) {
        self.send(key, "boss", TurnOrigin::Direct).await;
        self.decided(key).await;
    }

    async fn decided(&self, key: &str) {
        until(async || matches!(self.shown(key), "waiting" | "ask")).await;
        self.free(key).await;
    }

    async fn free(&self, key: &str) {
        until(async || {
            self.state.turns.reserve(ADMIN_OWNER, key).is_ok()
                && self.latest(key).await.status != "in_progress"
        })
        .await;
    }

    fn shown(&self, key: &str) -> &'static str {
        match self.state.delegation.limit_view(key)["state"].as_str() {
            Some("checking") => "checking",
            Some("waiting") => "waiting",
            Some("ask") => "ask",
            _ => "nothing",
        }
    }

    fn requests(&self) -> Vec<TurnRequest> {
        self.script.seen.lock().unwrap().clone()
    }

    async fn latest(&self, key: &str) -> InteractionRecord {
        self.state
            .sessions
            .latest_parent_turn(ADMIN_OWNER, key)
            .await
            .unwrap()
            .unwrap()
    }

    async fn mark(&self, id: i64) -> Value {
        let row = self.state.sessions.find_by_id(id).await.unwrap().unwrap();
        row.metadata[meta::AUTO_RESUME].clone()
    }

    async fn tick(&mut self, now: DateTime<Utc>) {
        self.starting.start_due(&self.state, now).await;
        for (_, start) in std::mem::take(&mut self.starting.lanes) {
            start.await.unwrap();
        }
    }

    async fn unread(&self) -> bool {
        let unread = self
            .state
            .sessions
            .unread_conversations(ADMIN_OWNER)
            .await
            .unwrap();
        !unread.is_empty()
    }

    async fn attention(&self) -> Value {
        let response = build_router(self.state.clone())
            .oneshot(
                Request::get("http://localhost/admin/chat/attention")
                    .header("x-kotoyose-admin", "1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    async fn act(&self, action: &str) -> (u16, Value) {
        let response = build_router(self.state.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("http://localhost/admin/chat/limit/{KEY}"))
                    .header("origin", "http://localhost")
                    .header("x-kotoyose-admin", "1")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"action": action}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }
}

#[tokio::test]
async fn a_limited_chat_continues_its_session_once_when_the_limit_resets() {
    let mut world = World::new();
    // 未読の基準を先に置く。
    assert!(!world.unread().await);
    world.resets_at(hours(2)).await;
    world.stop_at_limit(KEY).await;
    let stopped = world.latest(KEY).await;
    assert_eq!(stopped.metadata[meta::STOPPED]["cause"], "usage_limit");
    assert_eq!(world.shown(KEY), "waiting");
    assert!(
        !world.unread().await,
        "the continued turn reports the outcome"
    );

    world.tick(hours(1)).await;
    assert_eq!(world.requests().len(), 1, "the limit has not reset yet");

    world.script.limited.store(false, Ordering::SeqCst);
    world.tick(hours(3)).await;
    world.free(KEY).await;
    let requests = world.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].resume_session_id.as_deref(), Some("sess-1"));
    assert!(text_of(&requests[1]).contains("<limit-notification>"));
    let resumed = world.latest(KEY).await;
    assert_eq!(resumed.metadata[meta::TURN_ORIGIN], "limit_resume");
    assert_eq!(resumed.metadata[meta::WAKE_CHAIN], 1);
    assert_eq!(world.mark(stopped.id).await, "done");
    assert_eq!(world.shown(KEY), "nothing");
    assert!(world.unread().await);

    world.tick(hours(9)).await;
    assert_eq!(world.requests().len(), 2);
}

#[tokio::test]
async fn a_reset_hours_away_asks_first_and_waits_only_when_told() {
    let mut world = World::new();
    assert!(!world.unread().await);
    world.resets_at(hours(48)).await;
    world.stop_at_limit(KEY).await;
    assert_eq!(world.shown(KEY), "ask");
    assert!(world.unread().await, "the owner has to decide");
    world.script.limited.store(false, Ordering::SeqCst);
    world.tick(hours(49)).await;
    assert_eq!(world.requests().len(), 1);

    let (status, body) = world.act("wait").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["queue"]["limit"]["state"], "waiting");
    world.tick(hours(49)).await;
    world.free(KEY).await;
    assert_eq!(world.requests().len(), 2);
}

#[tokio::test]
async fn the_chat_list_is_told_which_chats_wait_for_a_limit() {
    let world = World::new();
    world.resets_at(hours(2)).await;
    world.stop_at_limit(KEY).await;
    let view = world.attention().await;
    assert_eq!(view["limits"][KEY]["state"], "waiting");
    assert_eq!(
        view["limits"][KEY],
        world.state.delegation.limit_view(KEY),
        "the same answer as the open chat's"
    );
    assert_eq!(view["running"], 0);
    assert_eq!(view["counts"]["total"], 0, "nothing needs the owner");
    world.act("cancel").await;
    assert_eq!(world.attention().await["limits"], json!({}));
}

#[tokio::test]
async fn an_unknown_reset_is_tried_a_few_times_with_growing_gaps() {
    let mut world = World::new();
    world.stop_at_limit(KEY).await;
    let mut gaps = Vec::new();
    while world.shown(KEY) == "waiting" {
        let view = world.state.delegation.limit_view(KEY);
        assert_eq!(view["resets_at"], Value::Null);
        let at = DateTime::parse_from_rfc3339(view["resume_at"].as_str().unwrap())
            .unwrap()
            .to_utc();
        gaps.push((at - Utc::now() + TimeDelta::seconds(5)).num_minutes());
        world.tick(at).await;
        world.decided(KEY).await;
    }
    assert_eq!(gaps, [5, 15, 60]);
    assert_eq!(world.shown(KEY), "ask");
    assert_eq!(world.requests().len(), 4);
}

#[tokio::test]
async fn resume_now_starts_at_once_and_does_not_count_as_automatic() {
    let world = World::new();
    world.resets_at(hours(2)).await;
    world.stop_at_limit(KEY).await;
    world.script.limited.store(false, Ordering::SeqCst);
    let (status, body) = world.act("now").await;
    assert_eq!(status, 200, "{body}");
    world.free(KEY).await;
    assert_eq!(world.requests().len(), 2);
    let row = world.latest(KEY).await;
    assert_eq!(row.metadata[meta::WAKE_CHAIN], Value::Null);
    assert_eq!(world.act("now").await.0, 409, "nothing is waiting any more");
}

#[tokio::test]
async fn cancelling_or_sending_a_message_drops_the_plan() {
    for cancel in [true, false] {
        let mut world = World::new();
        world.resets_at(hours(2)).await;
        world.stop_at_limit(KEY).await;
        let stopped = world.latest(KEY).await.id;
        world.script.limited.store(false, Ordering::SeqCst);
        if cancel {
            assert_eq!(world.act("cancel").await.0, 200);
        } else {
            world.send(KEY, "boss", TurnOrigin::Direct).await;
            world.free(KEY).await;
        }
        assert_eq!(world.mark(stopped).await, "skipped");
        let sent = world.requests().len();
        world.tick(hours(3)).await;
        assert_eq!(world.requests().len(), sent, "cancel: {cancel}");
    }
}

#[tokio::test]
async fn nothing_is_planned_when_off_or_when_the_connection_has_no_session() {
    for (enabled, model) in [(false, "boss"), (true, "flat")] {
        let world = World::new();
        world
            .state
            .config
            .write()
            .await
            .set_resume_after_limit(Some(enabled));
        world.send(KEY, model, TurnOrigin::Direct).await;
        world.free(KEY).await;
        assert_eq!(world.shown(KEY), "nothing");
        assert_eq!(
            world.latest(KEY).await.metadata[meta::AUTO_RESUME],
            Value::Null
        );
    }
}

#[tokio::test]
async fn chats_on_one_connection_start_one_at_a_time_and_share_a_new_reset() {
    let mut world = World::new();
    world.resets_at(hours(1)).await;
    for key in ["one", "two"] {
        world.stop_at_limit(key).await;
    }
    // 1 つ目がまた止まり、戻る時刻が延びたら、2 つ目もそこまで待つ。
    world.resets_at(hours(2)).await;
    world.tick(Utc::now() + TimeDelta::minutes(62)).await;
    assert_eq!(world.requests().len(), 3, "only one chat starts");
    world.decided("one").await;
    let at = |key: &str| world.state.delegation.limit_view(key)["resume_at"].clone();
    until(async || at("one") == at("two")).await;
    world.tick(Utc::now() + TimeDelta::minutes(62)).await;
    assert_eq!(world.requests().len(), 3);
}

#[tokio::test]
async fn the_auto_wake_limit_turns_a_plan_into_a_question() {
    let world = World::new();
    world
        .state
        .config
        .write()
        .await
        .settings
        .insert("auto_wake_default".into(), 0.into());
    world.resets_at(hours(1)).await;
    world.stop_at_limit(KEY).await;
    assert_eq!(world.shown(KEY), "ask");
}

/// メモリの予定を捨てて、起動時の処理をやり直す。
async fn restart(world: &World) {
    world.state.delegation.resumes.clear();
    plan_resumes(&world.state).await;
}

#[tokio::test]
async fn a_plan_survives_a_host_restart() {
    let mut world = World::new();
    world.resets_at(hours(2)).await;
    world.stop_at_limit(KEY).await;
    let planned = world.state.delegation.limit_view(KEY);
    restart(&world).await;
    assert_eq!(world.state.delegation.limit_view(KEY), planned);
    world.script.limited.store(false, Ordering::SeqCst);
    world.tick(hours(3)).await;
    world.free(KEY).await;
    assert_eq!(world.requests().len(), 2);

    // 再開の後は、もう一度起動しても送らない。
    restart(&world).await;
    assert_eq!(world.shown(KEY), "nothing");
}

#[tokio::test]
async fn a_plan_long_overdue_after_a_restart_asks_instead_of_starting() {
    let mut world = World::new();
    world.resets_at(hours(2)).await;
    world.stop_at_limit(KEY).await;
    let row = world.latest(KEY).await.id;
    let late = json!({(meta::LIMIT_WAIT): {"resume_at": hours(-7), "resets_at": hours(-7)}});
    merge_child_metadata(&world.state.sessions, row, &late).await;
    restart(&world).await;
    assert_eq!(world.shown(KEY), "ask");
    world.tick(hours(1)).await;
    assert_eq!(world.requests().len(), 1);
}

#[tokio::test]
async fn a_queued_message_waits_for_the_continued_turn() {
    let mut world = World::new();
    world.resets_at(hours(1)).await;
    world.stop_at_limit(KEY).await;
    world
        .state
        .sessions
        .enqueue_message(
            KEY,
            &json!("then test it"),
            &json!({"model": "boss", "selection": null, "reasoning_effort": null,
                    "cwd": null, "approvals": false}),
            crate::queue::LIMITS,
        )
        .await
        .unwrap();
    world
        .state
        .sessions
        .hold_queue(KEY, "usage_limit")
        .await
        .unwrap();
    world.script.limited.store(false, Ordering::SeqCst);
    world.tick(hours(2)).await;
    until(async || world.requests().len() == 3).await;
    assert_eq!(text_of(&world.requests()[2]), "then test it");
}

/// 委譲の子の行を、利用制限で止まった形で作る。
async fn limited_child(world: &World, resume_at: DateTime<Utc>) -> i64 {
    let id = world
        .state
        .sessions
        .record_received(InteractionRecord {
            api_key_name: Some(ADMIN_OWNER.into()),
            conversation_key: Some("child".into()),
            received_at: Utc::now(),
            model: "boss".into(),
            metadata: json!({
                "agent_origin": "subagent",
                "parent_conversation_key": KEY,
                "delegation_task_id": "task-1",
                "delegation_label": "writer",
                "delivered_at": Utc::now(),
                "stopped": {"cause": "usage_limit", "at": Utc::now()},
                "auto_resume": "pending",
                "limit_wait": {"resume_at": resume_at, "resets_at": resume_at},
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    world
        .state
        .sessions
        .record_failed(id, "limit")
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn the_parent_is_told_when_a_limited_child_can_go_on() {
    let mut world = World::new();
    world.script.limited.store(false, Ordering::SeqCst);
    world.send(KEY, "boss", TurnOrigin::Direct).await;
    world.free(KEY).await;
    let child = limited_child(&world, hours(1)).await;
    restart(&world).await;
    world.tick(Utc::now()).await;
    assert_eq!(world.requests().len(), 1);
    world.tick(hours(2)).await;
    until(async || world.requests().len() == 2).await;
    let told = text_of(&world.requests()[1]);
    assert!(
        told.contains("<conversation-id>child</conversation-id>"),
        "{told}"
    );
    assert!(told.contains("ready to continue"), "{told}");
    assert_eq!(world.mark(child).await, "done");
}

#[tokio::test]
async fn a_limited_child_tells_its_parent_the_time_and_promises_a_notice_only_if_it_is_near() {
    for (away, promised) in [(1, true), (48, false)] {
        let world = World::new();
        world.resets_at(hours(away)).await;
        world.send("child", "boss", TurnOrigin::Direct).await;
        let turn = world.state.turns.list(ADMIN_OWNER).remove(0);
        let turn = world.state.turns.get(ADMIN_OWNER, &turn.turn_id).unwrap();
        turn.wait_end().await;
        assert!(hit(&turn));
        let told = child_stopped(&world.state, &turn, Mode::Async, Some(KEY)).await;
        assert!(told.contains("It resets at 20"), "{told}");
        assert_eq!(told.contains("You will get a notification"), promised);
        let reminders = world.state.delegation.limits.reminders.lock().unwrap();
        assert_eq!(reminders.len(), usize::from(promised));
    }
}
