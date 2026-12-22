//! 途中指示 (`POST /admin/chat/turns/{id}/steer`): 渡る / キューへ落ちる / 未確認のあとに渡らなかった。
//! 偽の driver が steer の返事 (accepted / delivered / undelivered) を決める。
use super::{World, YAML, done, until};
use crate::{ADMIN_OWNER, AdminAuthConfig, AppState, build_router, turns::LiveTurn};
use async_trait::async_trait;
use axum::{body::Body, http::Request};
use kotoyose_domain::{ConfigV2, TurnEvent};
use kotoyose_runtime::{
    AgentDriver, NotSteerable, RuntimeError, SteerAck, SteerFailure, Steerable, TurnRequest,
    TurnStream,
};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;
use tower::ServiceExt;

#[derive(Clone, Copy, Default)]
enum Reply {
    /// 書いて受けられ、モデルに渡った (driver が `UserSteer` を自分のストリームに流す)。
    #[default]
    Deliver,
    /// 受けられず、すぐ渡せなかった。
    Reject,
    /// 書いたが、渡ったかは確かめられなかった。
    Unconfirm,
    /// 受けたが、渡ったかはまだ。返事の口は手元に残す。
    HoldAccepted,
    /// 受けたことも言わない。返事の口は手元に残す。
    HoldPending,
}

/// 先頭の語で振る舞いを選ぶ。`steer` は受け口を開いて steer を受け、`plain` は開かず、
/// `unsupported` は受けられないと決め、それ以外は入力をそのまま返して終わる (キューから流れた turn)。
#[derive(Default)]
struct Steering(Arc<Shared>);

#[derive(Default)]
struct Shared {
    reply: Mutex<Reply>,
    /// 受け取った steer の本文。
    steers: Mutex<Vec<String>>,
    /// 受け取った入力 (turn ごとの最後のメッセージ)。
    inputs: Mutex<Vec<String>>,
    /// 手元に残した返事の口と本文。
    held: Mutex<Vec<(SteerAck, String)>>,
    /// 待っている turn を 1 つ終わらせる。
    finish: Arc<Notify>,
    /// 手元に残した steer を、渡ったことにする (未確認のあとに渡る場合)。
    deliver: Arc<Notify>,
}

#[async_trait]
impl AgentDriver for Steering {
    async fn run_turn(&self, request: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let task = super::text_of(&request);
        self.0.inputs.lock().unwrap().push(task.clone());
        let this = self.0.clone();
        let inbox = request.steer.clone();
        Ok(Box::pin(async_stream::stream! {
            let word = task.split_whitespace().next().unwrap_or_default().to_owned();
            match word.as_str() {
                "steer" => {
                    let mut receiver = inbox.as_ref().and_then(|inbox| inbox.open()).expect("a steer inbox");
                    receiver.set(Steerable::Yes);
                    yield TurnEvent::TextDelta { text: "first".into(), block: None };
                    loop {
                        tokio::select! {
                            Some(steer) = receiver.recv() => {
                                this.steers.lock().unwrap().push(steer.text.clone());
                                let reply = *this.reply.lock().unwrap();
                                match reply {
                                    Reply::Deliver => {
                                        steer.ack.accepted();
                                        steer.ack.delivered();
                                        yield TurnEvent::UserSteer { text: steer.text };
                                        // 実際の claude driver と同じく、2 つ目の turn の本文の前に区切りを入れる。
                                        yield TurnEvent::TextDelta { text: "\n\n".into(), block: None };
                                        yield TurnEvent::TextDelta { text: "second".into(), block: None };
                                    }
                                    Reply::Reject => steer.ack.undelivered(SteerFailure::Rejected),
                                    Reply::Unconfirm => steer.ack.undelivered(SteerFailure::Unconfirmed),
                                    Reply::HoldAccepted => {
                                        steer.ack.accepted();
                                        this.held.lock().unwrap().push((steer.ack, steer.text));
                                    }
                                    Reply::HoldPending => this.held.lock().unwrap().push((steer.ack, steer.text)),
                                }
                            }
                            _ = this.deliver.notified() => {
                                let held = this.held.lock().unwrap().drain(..).collect::<Vec<_>>();
                                for (ack, text) in held {
                                    ack.accepted();
                                    ack.delivered();
                                    yield TurnEvent::UserSteer { text };
                                    yield TurnEvent::TextDelta { text: "\n\n".into(), block: None };
                                    yield TurnEvent::TextDelta { text: "second".into(), block: None };
                                }
                            }
                            _ = this.finish.notified() => break,
                        }
                    }
                    yield done();
                }
                "plain" => {
                    this.finish.notified().await;
                    yield done();
                }
                "unsupported" => {
                    if let Some(inbox) = &inbox {
                        inbox.decide(Steerable::No(NotSteerable::Unsupported));
                    }
                    this.finish.notified().await;
                    yield done();
                }
                _ => {
                    yield TurnEvent::TextDelta { text: format!("ok:{task}"), block: None };
                    yield done();
                }
            }
        }))
    }
}

impl std::ops::Deref for Steering {
    type Target = Shared;
    fn deref(&self) -> &Shared {
        &self.0
    }
}

impl Shared {
    fn steers(&self) -> Vec<String> {
        self.steers.lock().unwrap().clone()
    }

    fn inputs(&self) -> Vec<String> {
        self.inputs.lock().unwrap().clone()
    }

    fn undeliver_held(&self, why: SteerFailure) {
        for (ack, _) in self.held.lock().unwrap().drain(..) {
            ack.undelivered(why);
        }
    }
}

struct Steered {
    world: World,
    driver: Arc<Steering>,
}

fn steered(pool: StoragePool, key: String) -> Steered {
    let driver = Arc::new(Steering::default());
    let drivers: HashMap<String, Arc<dyn AgentDriver>> =
        HashMap::from([("local".into(), driver.clone() as Arc<dyn AgentDriver>)]);
    let state = AppState::with_drivers(
        ConfigV2::from_yaml_str(YAML).unwrap(),
        None,
        pool,
        AdminAuthConfig::new("admin", None),
        None,
        drivers,
    );
    crate::queue::install_release_hook(&state);
    state.queue.steers.set_accept_wait(Duration::from_secs(10));
    Steered {
        world: World {
            state,
            script: Arc::default(),
            key,
        },
        driver,
    }
}

/// メモリと (あれば) PostgreSQL の両方で回す。
async fn each(test: impl AsyncFn(Steered)) {
    let _shared = super::GLOBAL.read().await;
    test(steered(
        StoragePool::memory(),
        format!("s-{}", uuid::Uuid::new_v4()),
    ))
    .await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = StoragePool::connect(Some(&url)).await.unwrap();
        let world = steered(pool.clone(), format!("s-pg-{}", uuid::Uuid::new_v4()));
        let key = world.world.key.clone();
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

impl Steered {
    /// 最初の語が `word` の turn を始め、受け口が `Yes` になる (または、ならないと分かる) まで待つ。
    async fn running(&self, word: &str) -> Arc<LiveTurn> {
        let before = self.driver.inputs().len();
        let turn = crate::routes::chat_turn::start_turn(
            self.world.state.clone(),
            self.world
                .turn_start(word, crate::routes::chat_turn::TurnOrigin::Direct),
        )
        .await
        .unwrap();
        until(|| self.driver.inputs().len() > before).await;
        if word.starts_with("steer") {
            until(|| matches!(turn.steerable(), Steerable::Yes)).await;
        }
        turn
    }

    /// 未確認を見る試験だけ、確認を待つ上限を短くする。
    fn short_wait(&self) {
        self.world
            .state
            .queue
            .steers
            .set_accept_wait(Duration::from_millis(150));
    }

    fn steer_body(text: &str, request_id: &str) -> Value {
        json!({
            "text": text,
            "request_id": request_id,
            "settings": {"model": "boss", "selection": null, "reasoning_effort": null,
                         "cwd": null, "approvals": false},
        })
    }

    async fn steer(&self, turn: &LiveTurn, text: &str, request_id: &str) -> (u16, Value) {
        self.world
            .call(
                "POST",
                &format!("/admin/chat/turns/{}/steer", turn.turn_id),
                Some(Self::steer_body(text, request_id)),
            )
            .await
    }

    async fn queued_texts(&self) -> Vec<String> {
        self.world
            .snapshot()
            .await
            .items
            .iter()
            .map(|item| {
                item.content["content"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| item.content.to_string())
            })
            .collect()
    }

    async fn queue_len(&self) -> usize {
        self.world.snapshot().await.items.len()
    }

    /// 決着を見届ける task (`WorkGuard` を持つ) が全部終わるまで待つ。`base` は steer を送る前の数。
    async fn settled(&self, base: usize) {
        until(|| self.world.state.work.count() <= base).await;
    }

    /// 保存された turn のイベント。
    async fn events(&self, turn: &LiveTurn) -> Vec<Value> {
        let (status, body) = self
            .world
            .call(
                "GET",
                &format!("/admin/interactions/{}/events", turn.meta.interaction_id),
                None,
            )
            .await;
        assert_eq!(status, 200);
        body["events"].as_array().unwrap().clone()
    }

    async fn user_steers(&self, turn: &LiveTurn) -> Vec<String> {
        self.events(turn)
            .await
            .iter()
            .filter(|event| event["kind"] == "user_steer")
            .map(|event| event["payload"]["text"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn finish(&self, turn: &LiveTurn) {
        self.driver.finish.notify_one();
        turn.wait_end().await;
        self.world.quiet().await;
    }

    fn hold_reason(snapshot: &kotoyose_storage::QueueSnapshot) -> Option<String> {
        snapshot.hold.as_ref().map(|hold| hold.reason.clone())
    }
}

#[tokio::test]
async fn a_steerable_turn_takes_the_steer_and_records_it_as_an_event() {
    each(async |t| {
        let turn = t.running("steer a").await;
        let (status, body) = t.steer(&turn, "use the cache", "r1").await;
        assert_eq!(
            (status, &body["handled"], &body["confirmed"]),
            (200, &json!("steered"), &json!(true))
        );
        assert!(body.get("queue_id").is_none());
        assert_eq!(t.driver.steers(), ["use the cache"]);
        // 渡ったことは driver が自分のストリームに流すので、turn が終われば必ず保存されている (待ちは要らない)。
        t.finish(&turn).await;
        let events = t.events(&turn).await;
        let kinds: Vec<_> = events
            .iter()
            .map(|e| e["kind"].as_str().unwrap().to_owned())
            .collect();
        let steer_at = kinds.iter().position(|k| k == "user_steer").unwrap();
        assert_eq!(events[steer_at]["payload"]["text"], "use the cache");
        // 位置が決まる: 保留していた 1 つ目の本文を吐き出してから user_steer、その後に 2 つ目の本文、最後に done。
        assert_eq!(kinds[..steer_at].last().unwrap(), "text_delta", "{kinds:?}");
        assert_eq!(events[steer_at - 1]["payload"]["text"], "first");
        assert!(
            kinds[steer_at + 1..].iter().any(|k| k == "text_delta"),
            "{kinds:?}"
        );
        assert_eq!(kinds.last().unwrap(), "done");
        // 2 つ目の turn の本文は、1 つ目との間に「\n\n」が入って 1 つの応答になる。
        let (_, row) = t
            .world
            .call(
                "GET",
                &format!("/admin/interactions/{}", turn.meta.interaction_id),
                None,
            )
            .await;
        assert_eq!(row["response"], "first\n\nsecond");
        // 最初の依頼は変わらず (steer の本文は prompt にも response にも入らない)、キューにも何も積まれない。
        assert_eq!(row["prompt"].as_str().unwrap().trim(), "steer a");
        assert!(!row["response"].as_str().unwrap().contains("use the cache"));
        assert!(t.queued_texts().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_turn_that_cannot_steer_queues_the_text_and_runs_it_next() {
    each(async |t| {
        for word in ["plain", "unsupported"] {
            let turn = t.running(&format!("{word} a")).await;
            if word == "unsupported" {
                until(|| matches!(turn.steerable(), Steerable::No(NotSteerable::Unsupported)))
                    .await;
            }
            let (status, body) = t.steer(&turn, "do this next", &format!("r-{word}")).await;
            assert_eq!(
                (status, &body["handled"]),
                (200, &json!("queued")),
                "{word}: {body}"
            );
            let id = body["queue_id"].as_i64().expect("a queue id");
            assert_eq!(t.world.snapshot().await.items[0].id, id);
            assert!(t.driver.steers().is_empty());
            // turn が終わると、キューの文が次の turn として流れる。
            let seen = t.driver.inputs().len();
            t.driver.finish.notify_one();
            until(|| t.driver.inputs().len() > seen).await;
            t.world.quiet().await;
            assert!(t.driver.inputs().last().unwrap().contains("do this next"));
            assert!(t.queued_texts().await.is_empty());
        }
    })
    .await;
}

#[tokio::test]
async fn a_text_starting_with_a_slash_or_invisible_characters_goes_to_the_queue() {
    each(async |t| {
        let turn = t.running("steer a").await;
        for (n, text) in [
            "  /compact",
            "\u{feff}/compact",
            "\u{200b} \u{2060}/compact",
        ]
        .into_iter()
        .enumerate()
        {
            let (status, body) = t.steer(&turn, text, &format!("r{n}")).await;
            assert_eq!(
                (status, &body["handled"]),
                (200, &json!("queued")),
                "{text:?}"
            );
        }
        assert!(t.driver.steers().is_empty());
        assert_eq!(t.queue_len().await, 3);
        // 先頭が `/` でなければ、途中に `/` があっても渡る。
        t.world.call("DELETE", &t.world.url(""), None).await;
        let (_, body) = t.steer(&turn, "see src/main.rs", "ok").await;
        assert_eq!(body["handled"], "steered");
        t.finish(&turn).await;
    })
    .await;
}

#[tokio::test]
async fn a_nonempty_queue_keeps_its_order_and_takes_the_steer_too() {
    each(async |t| {
        let turn = t.running("steer a").await;
        let (status, _) = t.world.queue("earlier").await;
        assert_eq!(status, 201);
        let (_, body) = t.steer(&turn, "later", "r1").await;
        assert_eq!(body["handled"], "queued");
        assert!(t.driver.steers().is_empty());
        assert_eq!(t.queue_len().await, 2);
        t.finish(&turn).await;
    })
    .await;
}

#[tokio::test]
async fn a_text_over_the_driver_limit_goes_to_the_queue() {
    each(async |t| {
        let turn = t.running("steer a").await;
        let long = "x".repeat(64 * 1024 + 1);
        let (status, body) = t.steer(&turn, &long, "r1").await;
        assert_eq!((status, &body["handled"]), (200, &json!("queued")));
        assert!(t.driver.steers().is_empty());
        // 上限ちょうどは渡る (キューは空なので順番の問題もない)。
        t.world.call("DELETE", &t.world.url(""), None).await;
        let (_, body) = t.steer(&turn, &"y".repeat(64 * 1024), "r2").await;
        assert_eq!(body["handled"], "steered");
        t.finish(&turn).await;
        // 本文が 1 MiB を超える要求は 413。
        let turn = t.running("steer b").await;
        let (status, _) = t.steer(&turn, &"z".repeat(1024 * 1024 + 1), "r3").await;
        assert_eq!(status, 413);
        t.finish(&turn).await;
    })
    .await;
}

#[tokio::test]
async fn a_rejected_steer_within_the_wait_goes_back_to_the_queue() {
    each(async |t| {
        *t.driver.reply.lock().unwrap() = Reply::Reject;
        let turn = t.running("steer a").await;
        let (status, body) = t.steer(&turn, "second thought", "r1").await;
        assert_eq!(
            (status, &body["handled"]),
            (200, &json!("queued")),
            "{body}"
        );
        assert!(body["queue_id"].is_i64());
        assert!(body.get("held").is_none());
        assert_eq!(t.queue_len().await, 1);
        // イベントには残らない。
        t.finish(&turn).await;
        assert!(t.user_steers(&turn).await.is_empty());
        assert!(t.driver.inputs().last().unwrap().contains("second thought"));
    })
    .await;
}

#[tokio::test]
async fn an_unconfirmed_steer_is_queued_on_hold_and_never_sent_by_itself() {
    each(async |t| {
        *t.driver.reply.lock().unwrap() = Reply::Unconfirm;
        let turn = t.running("steer a").await;
        let (status, body) = t.steer(&turn, "maybe delivered", "r1").await;
        assert_eq!(
            (status, &body["handled"]),
            (200, &json!("queued")),
            "{body}"
        );
        assert_eq!(body["held"], "steer_unconfirmed");
        let snapshot = t.world.snapshot().await;
        assert_eq!(snapshot.items.len(), 1);
        assert_eq!(
            Steered::hold_reason(&snapshot).as_deref(),
            Some("steer_unconfirmed")
        );
        // turn が正常に終わっても、流れない。
        let seen = t.driver.inputs().len();
        t.finish(&turn).await;
        assert_eq!(t.driver.inputs().len(), seen);
        assert_eq!(t.queue_len().await, 1);
        // 利用者が Send now を押すと流れる。
        let (status, _) = t.world.call("POST", &t.world.url("/send-now"), None).await;
        assert_eq!(status, 200);
        until(|| t.driver.inputs().len() > seen).await;
        t.world.quiet().await;
        assert!(
            t.driver
                .inputs()
                .last()
                .unwrap()
                .contains("maybe delivered")
        );
    })
    .await;
}

#[tokio::test]
async fn an_unconfirmed_steer_that_turns_out_unconfirmed_later_is_held_once() {
    each(async |t| {
        t.short_wait();
        *t.driver.reply.lock().unwrap() = Reply::HoldPending;
        let turn = t.running("steer a").await;
        let base = t.world.state.work.count();
        // 確認が上限内に来ない。未確認のまま steered を返す。
        let (status, body) = t.steer(&turn, "later please", "r1").await;
        assert_eq!(
            (status, &body["handled"], &body["confirmed"]),
            (200, &json!("steered"), &json!(false))
        );
        assert!(t.world.snapshot().await.items.is_empty());
        // 決着を見届ける task が数えられている (drain はこの間 idle にならない)。
        assert_eq!(t.world.state.work.count(), base + 1);
        t.driver.undeliver_held(SteerFailure::Unconfirmed);
        t.settled(base).await;
        let snapshot = t.world.snapshot().await;
        assert_eq!(snapshot.items.len(), 1);
        assert_eq!(
            Steered::hold_reason(&snapshot).as_deref(),
            Some("steer_unconfirmed")
        );
        // 同じ request_id の再送は結果を返すだけ (steer も積みも増えない)。
        let (_, again) = t.steer(&turn, "later please", "r1").await;
        assert_eq!(again["handled"], "steered");
        assert_eq!(t.driver.steers().len(), 1);
        assert_eq!(t.queue_len().await, 1);
        t.finish(&turn).await;
        // 保留なので流れず、二重にもならない。
        let delivered = t
            .driver
            .inputs()
            .iter()
            .filter(|i| i.contains("later please"))
            .count();
        assert_eq!(delivered, 0);
        assert_eq!(t.queue_len().await, 1);
        assert!(t.user_steers(&turn).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_undelivered_steer_after_the_wait_is_queued_once_and_sent_once() {
    each(async |t| {
        t.short_wait();
        *t.driver.reply.lock().unwrap() = Reply::HoldPending;
        let turn = t.running("steer a").await;
        let base = t.world.state.work.count();
        let (_, body) = t.steer(&turn, "later please", "r1").await;
        assert_eq!(body["confirmed"], false);
        t.driver.undeliver_held(SteerFailure::Rejected);
        t.settled(base).await;
        assert_eq!(t.queue_len().await, 1);
        t.finish(&turn).await;
        let delivered = t
            .driver
            .inputs()
            .iter()
            .filter(|i| i.contains("later please"))
            .count();
        assert_eq!(delivered, 1);
        assert!(t.user_steers(&turn).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_unconfirmed_steer_that_is_delivered_later_leaves_one_event_and_nothing_queued() {
    each(async |t| {
        t.short_wait();
        *t.driver.reply.lock().unwrap() = Reply::HoldPending;
        let turn = t.running("steer a").await;
        let base = t.world.state.work.count();
        let (_, body) = t.steer(&turn, "slow but sure", "r1").await;
        assert_eq!(body["confirmed"], false);
        t.driver.deliver.notify_one();
        t.settled(base).await;
        t.finish(&turn).await;
        assert_eq!(t.user_steers(&turn).await, ["slow but sure"]);
        assert!(t.world.snapshot().await.items.is_empty());
        assert_eq!(t.driver.steers().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_steer_that_fails_after_the_turn_ended_is_queued_and_sent() {
    each(async |t| {
        *t.driver.reply.lock().unwrap() = Reply::HoldAccepted;
        let turn = t.running("steer a").await;
        let (status, body) = t.steer(&turn, "too late", "r1").await;
        assert_eq!(
            (status, &body["handled"], &body["confirmed"]),
            (200, &json!("steered"), &json!(true))
        );
        // 渡ったと決まる前に turn が終わる。
        t.finish(&turn).await;
        assert!(t.world.snapshot().await.items.is_empty());
        assert!(t.user_steers(&turn).await.is_empty());
        // 終わったあとで渡せなかったと分かる。会話は空いているので、そのまま次の turn として流れる。
        let seen = t.driver.inputs().len();
        t.driver.undeliver_held(SteerFailure::TurnEnded);
        until(|| t.driver.inputs().len() > seen).await;
        t.world.quiet().await;
        assert!(t.driver.inputs().last().unwrap().contains("too late"));
        assert!(t.world.snapshot().await.items.is_empty());
        assert_eq!(t.driver.steers().len(), 1);
    })
    .await;
}

/// 停止した turn の後で戻った steer は、勝手に走らず保留になる (空のキューへ戻る場合も同じ)。
#[tokio::test]
async fn a_steer_returned_after_a_stop_is_held_instead_of_sent() {
    each(async |t| {
        *t.driver.reply.lock().unwrap() = Reply::HoldAccepted;
        let turn = t.running("steer a").await;
        let base = t.world.state.work.count();
        let (_, body) = t.steer(&turn, "after the stop", "r1").await;
        assert_eq!(body["handled"], "steered");
        assert!(t.world.state.turns.cancel(&turn.turn_id));
        turn.wait_end().await;
        t.world.quiet().await;
        // 停止で終わった後に、渡せなかったと分かる。キューは空だった。
        let seen = t.driver.inputs().len();
        t.driver.undeliver_held(SteerFailure::TurnEnded);
        t.settled(base).await;
        let snapshot = t.world.snapshot().await;
        assert_eq!(snapshot.items.len(), 1);
        assert_eq!(Steered::hold_reason(&snapshot).as_deref(), Some("stopped"));
        assert_eq!(t.driver.inputs().len(), seen, "nothing was sent");
        assert!(!t.world.state.turns.is_reserved(ADMIN_OWNER, &t.world.key));
    })
    .await;
}

#[tokio::test]
async fn a_returned_steer_is_queued_even_when_the_queue_is_full() {
    each(async |t| {
        t.short_wait();
        *t.driver.reply.lock().unwrap() = Reply::HoldPending;
        let turn = t.running("steer a").await;
        let base = t.world.state.work.count();
        let (_, body) = t.steer(&turn, "must not vanish", "r1").await;
        assert_eq!(body["handled"], "steered");
        // 送ったあとでキューが満杯になる。
        for n in 0..crate::queue::MAX_ITEMS {
            let (status, _) = t.world.queue(&format!("filler {n}")).await;
            assert_eq!(status, 201);
        }
        t.driver.undeliver_held(SteerFailure::Rejected);
        t.settled(base).await;
        assert_eq!(t.queue_len().await, crate::queue::MAX_ITEMS + 1);
        assert!(
            t.queued_texts()
                .await
                .iter()
                .any(|text| text.contains("must not vanish"))
        );
        // 満杯のキューへ新しい steer を送ると、通常のキューと同じく断る。
        let (status, body) = t.steer(&turn, "one more", "r2").await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (409, &json!("queue_full"))
        );
        t.driver.finish.notify_one();
        turn.wait_end().await;
    })
    .await;
}

#[tokio::test]
async fn an_undelivered_steer_is_discarded_quietly_when_its_conversation_was_deleted() {
    each(async |t| {
        *t.driver.reply.lock().unwrap() = Reply::HoldAccepted;
        let turn = t.running("steer a").await;
        let base = t.world.state.work.count();
        let (_, body) = t.steer(&turn, "in flight", "r1").await;
        assert_eq!(body["handled"], "steered");
        // 渡ったか決まる前に、会話が削除された。そのあと渡らなかったと分かる。
        t.world
            .state
            .sessions
            .delete_session(&t.world.key)
            .await
            .unwrap();
        t.driver.undeliver_held(SteerFailure::Rejected);
        t.settled(base).await;
        // 孤児の行を残さず、会話も復活せず、警告も出さずに捨てる。
        assert_eq!(t.world.snapshot().await, Default::default());
        assert_eq!(
            t.world
                .state
                .sessions
                .queued_count(&t.world.key)
                .await
                .unwrap(),
            0
        );
        t.driver.finish.notify_one();
        turn.wait_end().await;
        t.world.quiet().await;
        let events: Vec<_> = futures_util::StreamExt::collect(turn.subscribe(0)).await;
        assert!(
            !events
                .iter()
                .any(|(_, event)| matches!(event, TurnEvent::Warning { .. })),
            "{events:?}"
        );
        assert_eq!(t.world.snapshot().await, Default::default());
    })
    .await;
}

#[tokio::test]
async fn a_steer_without_settings_queues_with_the_turns_folder_consent_and_connection() {
    each(async |t| {
        let folder = std::env::temp_dir().join(format!("steer-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let cwd = folder.to_string_lossy().into_owned();
        // フォルダと同意つきで始めた turn。`turn_settings` は、始めたときの送信の形を覚える。
        let mut start = t
            .world
            .turn_start("plain a", crate::routes::chat_turn::TurnOrigin::Direct);
        start.body = serde_json::from_value(json!({
            "model": "boss", "stream": true, "cwd": cwd,
            "selection": {"allow_training_workspace": true, "approval": "read-only"},
            "messages": [{"role": "user", "content": "plain a"}],
        }))
        .unwrap();
        let turn = crate::routes::chat_turn::start_turn(t.world.state.clone(), start)
            .await
            .unwrap();
        until(|| !t.driver.inputs().is_empty()).await;
        let settings = turn.meta.turn_settings.clone().unwrap();
        assert_eq!(settings["cwd"], json!(cwd));
        // `settings` を省いた steer は、その設定でキューへ積まれる。同意とフォルダは項目に残り、
        // モデルと一緒に決まらないもの (承認 preset) は残らない。
        let (status, body) = t
            .world
            .call(
                "POST",
                &format!("/admin/chat/turns/{}/steer", turn.turn_id),
                Some(json!({"text": "next", "request_id": "r1"})),
            )
            .await;
        assert_eq!(
            (status, &body["handled"]),
            (200, &json!("queued")),
            "{body}"
        );
        let item = t.world.snapshot().await.items.remove(0);
        assert_eq!(item.settings["cwd"], json!(cwd));
        assert_eq!(
            item.settings["selection"],
            json!({"allow_training_workspace": true})
        );
        // 送る時点で、同じフォルダなら cwd と同意が戻る。
        t.world
            .state
            .sessions
            .patch_session_settings(
                &t.world.key,
                &kotoyose_storage::SessionSettingsPatch {
                    cwd: Some(Some(cwd.clone())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let items = t.world.snapshot().await.items;
        let sent = crate::queue::start_for(&t.world.state, &t.world.key, &items)
            .await
            .unwrap()
            .body;
        assert_eq!(sent.cwd.as_deref(), Some(cwd.as_str()));
        assert!(sent.selection.unwrap().allow_training_workspace);
        t.finish(&turn).await;
        let _ = std::fs::remove_dir_all(folder);
    })
    .await;
}

/// 失敗は覚えない。同じ `(turn, request_id)` を、状況が変わってから送り直せる。並行して来た同じ id も、
/// 最初の呼び出しの失敗を見て、待っていた側が持ち主としてやり直す。
#[tokio::test]
async fn a_failed_request_is_not_remembered_and_waiters_retry() {
    each(async |t| {
        let turn = t.running("plain a").await;
        let mut ids = Vec::new();
        for n in 0..crate::queue::MAX_ITEMS {
            let (status, body) = t.world.queue(&format!("filler {n}")).await;
            assert_eq!(status, 201);
            ids.push(body["item"]["id"].as_i64().unwrap());
        }
        // 満杯: 断られる。
        let (status, body) = t.steer(&turn, "squeeze", "same").await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (409, &json!("queue_full"))
        );
        // 並行した 3 件も、どれも断られる (待っていた側はやり直して、同じく断られる)。
        let calls = (0..3).map(|_| t.steer(&turn, "squeeze", "same"));
        let replies = futures_util::future::join_all(calls).await;
        assert!(
            replies.iter().all(|(status, _)| *status == 409),
            "{replies:?}"
        );
        // 1 件消すと、同じ request_id で送り直せる。
        let (status, _) = t
            .world
            .call("DELETE", &t.world.url(&format!("/{}", ids[0])), None)
            .await;
        assert_eq!(status, 200);
        let calls = (0..3).map(|_| t.steer(&turn, "squeeze", "same"));
        let replies = futures_util::future::join_all(calls).await;
        assert!(
            replies.iter().all(|reply| reply == &replies[0]),
            "{replies:?}"
        );
        assert_eq!(
            (replies[0].0, &replies[0].1["handled"]),
            (200, &json!("queued"))
        );
        assert_eq!(
            t.queue_len().await,
            crate::queue::MAX_ITEMS,
            "added exactly once"
        );
        t.driver.finish.notify_one();
        turn.wait_end().await;
    })
    .await;
}

#[tokio::test]
async fn the_same_request_id_is_handled_once() {
    each(async |t| {
        let turn = t.running("steer a").await;
        let first = t.steer(&turn, "once", "same").await;
        let second = t.steer(&turn, "once", "same").await;
        assert_eq!(first, second);
        assert_eq!(t.driver.steers(), ["once"]);
        // 別の request_id は別の指示。
        let (_, other) = t.steer(&turn, "twice", "other").await;
        assert_eq!(other["handled"], "steered");
        assert_eq!(t.driver.steers(), ["once", "twice"]);
        t.finish(&turn).await;

        // キューへ落ちる場合も、同じ request_id は 1 件だけ積む。
        let plain = t.running("plain a").await;
        let (_, a) = t.steer(&plain, "queue me", "dup").await;
        let (_, b) = t.steer(&plain, "queue me", "dup").await;
        assert_eq!(a, b);
        assert_eq!(t.queue_len().await, 1);
        t.driver.finish.notify_one();
        plain.wait_end().await;
        t.world.quiet().await;
    })
    .await;
}

#[tokio::test]
async fn concurrent_requests_with_one_id_send_once() {
    each(async |t| {
        let turn = t.running("steer a").await;
        let calls = (0..4).map(|_| t.steer(&turn, "race", "same"));
        let replies = futures_util::future::join_all(calls).await;
        assert!(
            replies.iter().all(|reply| reply == &replies[0]),
            "{replies:?}"
        );
        assert_eq!(t.driver.steers(), ["race"]);
        t.finish(&turn).await;
    })
    .await;
}

#[tokio::test]
async fn a_finished_conversation_answers_idle_and_stores_nothing() {
    each(async |t| {
        let turn = t.running("steer a").await;
        t.finish(&turn).await;
        let (status, body) = t.steer(&turn, "anyone there", "r1").await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (409, &json!("idle")),
            "{body}"
        );
        assert!(t.world.snapshot().await.items.is_empty());
        // 失敗は覚えず、同じ request_id で次の turn へ送り直せる。
        let again = t.running("steer b").await;
        let (status, body) = t.steer(&again, "anyone there", "r1").await;
        assert_eq!((status, &body["handled"]), (200, &json!("steered")));
        t.finish(&again).await;
    })
    .await;
}

#[tokio::test]
async fn csrf_unknown_turn_and_input_are_checked() {
    each(async |t| {
        let turn = t.running("steer a").await;
        let url = format!("/admin/chat/turns/{}/steer", turn.turn_id);
        // CSRF の印が無い。
        let request = Request::builder()
            .method("POST")
            .uri(format!("http://localhost{url}"))
            .header("content-type", "application/json")
            .body(Body::from(Steered::steer_body("x", "r").to_string()))
            .unwrap();
        let response = build_router(t.world.state.clone())
            .oneshot(request)
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 403);
        // 知らない turn。
        let (status, _) = t
            .world
            .call(
                "POST",
                "/admin/chat/turns/nope/steer",
                Some(Steered::steer_body("x", "r")),
            )
            .await;
        assert_eq!(status, 404);
        // 空の本文・request_id、長すぎる request_id。長さは文字数で数える。
        for (text, id) in [
            ("  ", "r".to_owned()),
            ("x", String::new()),
            ("x", "i".repeat(129)),
        ] {
            let (status, _) = t.steer(&turn, text, &id).await;
            assert_eq!(status, 422, "{text:?} {id:?}");
        }
        assert!(t.driver.steers().is_empty());
        let (status, _) = t.steer(&turn, "x", &"あ".repeat(128)).await;
        assert_eq!(status, 200, "128 multibyte characters are allowed");
        t.finish(&turn).await;
    })
    .await;
}

/// 他の所有者の turn は、レジストリの段で見えない (HTTP の管理者は 1 つの所有者だけなので、ここから先は
/// HTTP では届かない分岐。ハンドラはこの `get` に頼っている)。
#[tokio::test]
async fn the_registry_hides_a_turn_from_other_owners() {
    each(async |t| {
        let turn = t.running("steer a").await;
        assert!(
            t.world
                .state
                .turns
                .get("someone-else", &turn.turn_id)
                .is_none()
        );
        assert!(
            t.world
                .state
                .turns
                .get(ADMIN_OWNER, &turn.turn_id)
                .is_some()
        );
        t.finish(&turn).await;
    })
    .await;
}

#[tokio::test]
async fn a_delegated_child_turn_cannot_be_steered() {
    each(async |t| {
        let state = &t.world.state;
        let lease = state
            .turns
            .reserve(ADMIN_OWNER, "child-conversation")
            .unwrap();
        let live = state.turns.start_reserved(
            crate::turns::TurnMeta {
                owner: ADMIN_OWNER.into(),
                conversation_key: "child-conversation".into(),
                interaction_id: 1,
                model: "m".into(),
                request_id: "r".into(),
                context_breakdown: None,
                requested_pool: None,
                origin_child: true,
                turn_settings: None,
                turn_origin: Some("delegated"),
                wake_notices: None,
                queued: None,
                attached_files: None,
            },
            lease,
            |_, _| Box::pin(futures_util::stream::pending()),
        );
        let (status, body) = t.steer(&live, "hello child", "r1").await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (409, &json!("not_steerable"))
        );
        state.turns.cancel(&live.turn_id);
    })
    .await;
}

#[tokio::test]
async fn pending_steers_count_as_work_for_a_drain_and_a_drain_refuses_new_ones() {
    each(async |t| {
        t.short_wait();
        *t.driver.reply.lock().unwrap() = Reply::HoldPending;
        let turn = t.running("steer a").await;
        let work = &t.world.state.work;
        let base = work.count();
        t.steer(&turn, "in flight", "r1").await;
        assert_eq!(work.count(), base + 1, "the settle task is counted");
        t.driver.undeliver_held(SteerFailure::Rejected);
        t.settled(base).await;
        // 更新のために受付を止めている間は、新しい steer を断る (503)。
        work.drain(true);
        let (status, _) = t.steer(&turn, "during the drain", "r2").await;
        work.drain(false);
        assert_eq!(status, 503);
        assert_eq!(work.count(), base);
        t.finish(&turn).await;
    })
    .await;
}

#[tokio::test]
async fn a_nul_in_the_steer_is_replaced_in_the_stored_event() {
    each(async |t| {
        let turn = t.running("steer a").await;
        let (status, _) = t.steer(&turn, "bin\u{0}ary", "r1").await;
        assert_eq!(status, 200);
        // 保存を待たず終わらせてよい (`user_steer` は driver のストリームの中にある)。
        t.finish(&turn).await;
        assert_eq!(t.user_steers(&turn).await, ["bin\u{2400}ary"]);

        // キューへ落ちる経路も同じ置き換えを通る。
        let plain = t.running("plain a").await;
        let (status, body) = t.steer(&plain, "q\u{0}ueue", "r2").await;
        assert_eq!((status, &body["handled"]), (200, &json!("queued")));
        let stored = serde_json::to_string(&t.world.snapshot().await.items[0].content).unwrap();
        assert!(
            stored.contains('\u{2400}') && !stored.contains("\\u0000"),
            "{stored}"
        );
        t.driver.finish.notify_one();
        plain.wait_end().await;
        t.world.quiet().await;
    })
    .await;
}
