//! `run_oneshot` の試験。`state.drivers` に偽の driver を差して、送った入力と選んだ候補を確かめる。
use super::*;
use crate::{AdminAuthConfig, PoolRuntimeState};
use async_trait::async_trait;
use kotoyose_runtime::{AgentDriver, TurnStream};
use kotoyose_storage::{SecretStore, StoragePool};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

/// 偽の driver が次の呼び出しで返すもの。
#[derive(Clone)]
enum Step {
    /// このイベント列を返す。
    Events(Vec<TurnEvent>),
    /// `run_turn` 自体が失敗する。
    Start(fn() -> RuntimeError),
    /// 何も返さず終わらない。捨てられたら `dropped` を立てる。
    Hang,
    /// 1 文字ずつ無限に出す。読んだ数を `polled` に数え、捨てられたら `dropped` を立てる。
    Endless,
}

/// 偽の driver が受けた 1 回分。
struct Seen {
    req: TurnRequest,
    /// 呼ばれた時点で作業フォルダがあり、空だったか。
    cwd_empty_dir: bool,
}

#[derive(Default)]
struct Fake {
    steps: Mutex<VecDeque<Step>>,
    seen: Mutex<Vec<Seen>>,
    polled: Arc<AtomicUsize>,
    dropped: Arc<AtomicBool>,
    /// 受けた要求の会話キーで、このキャッシュに古い再開 id を仕込む (読み書きの検出用)。
    plant: Mutex<Option<Arc<kotoyose_runtime::SessionStateCache>>>,
}

impl Fake {
    fn new(steps: impl IntoIterator<Item = Step>) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(steps.into_iter().collect()),
            ..Self::default()
        })
    }

    fn calls(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    fn request(&self, index: usize) -> TurnRequest {
        self.seen.lock().unwrap()[index].req.clone()
    }

    fn message(&self, index: usize) -> String {
        match &self.request(index).messages[0].content {
            MessageContent::Text(text) => text.clone(),
            MessageContent::Parts(_) => unreachable!("text only"),
        }
    }
}

struct DropFlag(Arc<AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl AgentDriver for Fake {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let cwd_empty_dir = req
            .cwd
            .as_deref()
            .and_then(|cwd| std::fs::read_dir(cwd).ok())
            .is_some_and(|mut entries| entries.next().is_none());
        if let Some(cache) = &*self.plant.lock().unwrap() {
            cache.insert(req.conversation_key.clone(), "stale".into());
        }
        self.seen.lock().unwrap().push(Seen { req, cwd_empty_dir });
        let step = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request");
        match step {
            Step::Events(events) => Ok(Box::pin(futures_util::stream::iter(events))),
            Step::Start(error) => Err(error()),
            Step::Hang => {
                let flag = DropFlag(self.dropped.clone());
                Ok(Box::pin(async_stream::stream! {
                    let _flag = flag;
                    futures_util::future::pending::<()>().await;
                    yield done();
                }))
            }
            Step::Endless => {
                let (polled, flag) = (self.polled.clone(), DropFlag(self.dropped.clone()));
                Ok(Box::pin(async_stream::stream! {
                    let _flag = flag;
                    loop {
                        polled.fetch_add(1, Ordering::SeqCst);
                        yield text("x");
                    }
                }))
            }
        }
    }
}

fn text(text: &str) -> TurnEvent {
    TurnEvent::TextDelta {
        text: text.into(),
        block: None,
    }
}

fn done() -> TurnEvent {
    TurnEvent::Done {
        runtime_session_id: Some("session-from-the-driver".into()),
        finish_reason: "stop".into(),
    }
}

fn reply(output: &str) -> Step {
    Step::Events(vec![text(output), done()])
}

fn failure(code: &str) -> Step {
    Step::Events(vec![TurnEvent::Error {
        code: code.into(),
        message: "private diagnostics".into(),
        retryable: false,
    }])
}

fn connection(driver: &str, policy: &str) -> String {
    let auth = if driver == "claude" {
        "{kind: subscription}"
    } else {
        "{kind: api_key, secret: test-key, base_url: 'https://example.invalid/v1'}"
    };
    format!("{{driver: {driver}, on: local, data_policy: {policy}, auth: {auth}}}")
}

struct World {
    state: Arc<AppState>,
    limits: Limits,
    counters: Counters,
    _dir: tempfile::TempDir,
}

impl World {
    /// `(名前, driver, data_policy, 偽の driver)` の接続を持つ状態。偽の driver が無い接続は標準の dispatcher。
    fn new(connections: &[(&str, &str, &str, Option<Arc<Fake>>)]) -> Self {
        Self::with_secrets(connections, &[], "")
    }

    /// `secrets` は Secret store へ入れる (名前, 値)。接続の鍵 `test-key` は常に入る。
    fn with_secrets(
        connections: &[(&str, &str, &str, Option<Arc<Fake>>)],
        secrets: &[(&str, &str)],
        extra: &str,
    ) -> Self {
        let raw: Vec<_> = connections
            .iter()
            .map(|(name, driver, policy, fake)| (*name, connection(driver, policy), fake.clone()))
            .collect();
        Self::raw(&raw, secrets, extra)
    }

    /// 接続を `{...}` の YAML で直接書く版 (Child や bridge など)。
    fn raw(
        connections: &[(&str, String, Option<Arc<Fake>>)],
        secrets: &[(&str, &str)],
        extra: &str,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::new(dir.path().join("secrets.json"), [7; 32]);
        store.set("test-key", "sk-test-key-value", None).unwrap();
        for (name, value) in secrets {
            store.set(name, value, None).unwrap();
        }
        let mut yaml = String::from("version: 2\nconnections:\n");
        let mut drivers: HashMap<String, Arc<dyn AgentDriver>> = HashMap::new();
        for (name, definition, fake) in connections {
            yaml.push_str(&format!("  {name}: {definition}\n"));
            if let Some(fake) = fake {
                drivers.insert((*name).to_owned(), fake.clone());
            }
        }
        yaml.push_str(extra);
        let config = ConfigV2::from_yaml_str(&yaml).unwrap_or_else(|error| panic!("{error}"));
        Self {
            state: AppState::with_drivers(
                config,
                None,
                StoragePool::memory(),
                AdminAuthConfig::new("u", Some("p".into())),
                Some(store),
                drivers,
            ),
            limits: Limits::new(2, 100),
            counters: Counters::default(),
            _dir: dir,
        }
    }

    async fn run<T>(
        &self,
        names: &[&str],
        source: DataPolicy,
        validate: impl Fn(&str) -> Verdict<T>,
    ) -> Result<OneShotOutput<T>, OneShotError> {
        self.run_with("hello", names, source, 400, None, validate)
            .await
    }

    async fn run_with<T>(
        &self,
        input: &str,
        names: &[&str],
        source: DataPolicy,
        max_output_chars: usize,
        timeout: Option<Duration>,
        validate: impl Fn(&str) -> Verdict<T>,
    ) -> Result<OneShotOutput<T>, OneShotError> {
        let candidates: Vec<_> = names
            .iter()
            .map(|name| Candidate {
                connection: (*name).into(),
                model: "m".into(),
                effort: None,
            })
            .collect();
        let permit = self.limits.try_acquire_slot().expect("slot");
        run_oneshot(
            &self.state,
            OneShotRequest {
                purpose: "test",
                candidates: &candidates,
                source_policy: source,
                system: "SYSTEM PROMPT",
                input,
                max_output_chars,
                limits: &self.limits,
                counters: &self.counters,
                timeout,
            },
            permit,
            validate,
        )
        .await
    }
}

fn accept(output: &str) -> Verdict<String> {
    Verdict::Accept(output.trim().to_owned())
}

use DataPolicy::{NoTraining, TrainingAllowed, Unknown};

#[tokio::test]
async fn a_connection_the_policy_rejects_receives_no_request() {
    let policies = [NoTraining, TrainingAllowed, Unknown];
    let names = ["no_training", "trains", "unknown"];
    for source in policies {
        for (index, target) in policies.into_iter().enumerate() {
            let fake = Fake::new([reply("title")]);
            let world = World::new(&[("target", "openai", names[index], Some(fake.clone()))]);
            let result = world.run(&["target"], source, accept).await;
            if policy_allows(source, target) {
                assert!(result.is_ok(), "{source:?} -> {target:?}");
                assert_eq!(fake.calls(), 1);
            } else {
                assert_eq!(
                    result,
                    Err(OneShotError::NoCandidate),
                    "{source:?} -> {target:?}"
                );
                assert_eq!(fake.calls(), 0, "{source:?} -> {target:?} sent a request");
                assert_eq!(world.counters.snapshot().calls, 0);
                assert_eq!(world.counters.snapshot().skipped["policy"], 1);
            }
        }
    }
}

#[tokio::test]
async fn a_rejected_candidate_is_skipped_and_the_next_one_is_used() {
    let rejected = Fake::new([]);
    let allowed = Fake::new([reply("title")]);
    let world = World::new(&[
        ("trains", "openai", "trains", Some(rejected.clone())),
        ("safe", "openai", "no_training", Some(allowed.clone())),
    ]);
    let output = world
        .run(&["trains", "safe"], NoTraining, accept)
        .await
        .unwrap();
    assert_eq!(
        (output.value.as_str(), output.connection.as_str()),
        ("title", "safe")
    );
    assert_eq!(rejected.calls(), 0);
    assert_eq!(allowed.calls(), 1);
}

#[tokio::test]
async fn child_and_bridge_connections_receive_no_request_even_with_a_driver_registered() {
    let (child, bridge, base) = (Fake::new([]), Fake::new([]), Fake::new([]));
    let world = World::raw(
        &[
            (
                "base",
                connection("openai", "no_training"),
                Some(base.clone()),
            ),
            (
                "kid",
                "{driver: claude, on: 'child:win', auth: {kind: subscription}}".into(),
                Some(child.clone()),
            ),
            (
                "bri",
                "{driver: claude, on: local, auth: {kind: bridge, connection: base}}".into(),
                Some(bridge.clone()),
            ),
        ],
        &[],
        "",
    );
    let result = world.run(&["kid", "bri"], Unknown, accept).await;
    assert_eq!(result, Err(OneShotError::NoCandidate));
    assert_eq!((child.calls(), bridge.calls(), base.calls()), (0, 0, 0));
    let skipped = world.counters.snapshot().skipped;
    assert_eq!((skipped["child"], skipped["bridge"]), (1, 1));
    assert_eq!(world.counters.snapshot().calls, 0);
}

#[tokio::test]
async fn candidates_are_tried_in_order_and_unusable_ones_are_skipped() {
    let codex = Fake::new([]);
    let first = Fake::new([failure("provider_error")]);
    let second = Fake::new([reply("from second")]);
    let third = Fake::new([]);
    let world = World::new(&[
        ("codex", "codex", "no_training", Some(codex.clone())),
        ("first", "openai", "no_training", Some(first.clone())),
        ("second", "openai", "no_training", Some(second.clone())),
        ("third", "openai", "no_training", Some(third.clone())),
    ]);
    let output = world
        .run(
            &["absent", "codex", "first", "second", "third"],
            NoTraining,
            accept,
        )
        .await
        .unwrap();
    assert_eq!(output.connection, "second");
    assert_eq!(
        (codex.calls(), first.calls(), second.calls(), third.calls()),
        (0, 1, 1, 0)
    );
    let skipped = world.counters.snapshot().skipped;
    assert_eq!((skipped["missing"], skipped["driver"]), (1, 1));
    // 普通の失敗は接続を外さない。
    assert!(!world.state.oneshot_cooldowns.is_cooling("first"));
}

#[tokio::test]
async fn auth_rate_limit_credits_and_missing_model_cool_the_connection_for_five_minutes() {
    let cases: [(&str, Step); 5] = [
        ("auth", failure("authentication_failed")),
        ("rate_limited", failure("rate_limited")),
        ("credits", failure("credits_exhausted")),
        ("unavailable", failure("unsupported_model")),
        ("auth", Step::Start(|| RuntimeError::AuthenticationFailed)),
    ];
    for (reason, step) in cases {
        let bad = Fake::new([step]);
        let good = Fake::new([reply("one"), reply("two")]);
        let world = World::new(&[
            ("bad", "openai", "no_training", Some(bad.clone())),
            ("good", "openai", "no_training", Some(good.clone())),
        ]);
        let output = world
            .run(&["bad", "good"], NoTraining, accept)
            .await
            .unwrap();
        assert_eq!(output.connection, "good", "{reason}");
        assert!(world.state.oneshot_cooldowns.is_cooling("bad"), "{reason}");
        assert_eq!(world.counters.snapshot().cooled[reason], 1);
        // 外している間は、先頭の候補へ何も送らない。
        world
            .run(&["bad", "good"], NoTraining, accept)
            .await
            .unwrap();
        assert_eq!(
            bad.calls(),
            1,
            "{reason}: the cooled connection was called again"
        );
        assert_eq!(good.calls(), 2);
    }
}

#[tokio::test]
async fn the_cooldown_lasts_five_minutes() {
    let cooldowns = Cooldowns::default();
    let now = std::time::Instant::now();
    cooldowns.cool_at("a", now);
    assert!(cooldowns.is_cooling_at("a", now + Duration::from_secs(299)));
    assert!(!cooldowns.is_cooling_at("a", now + Duration::from_secs(300)));
    assert!(!cooldowns.is_cooling_at("b", now));
}

#[tokio::test]
async fn only_cooled_connections_means_no_candidate() {
    let fake = Fake::new([]);
    let world = World::new(&[("only", "openai", "no_training", Some(fake.clone()))]);
    world.state.oneshot_cooldowns.cool("only");
    let result = world.run(&["only"], NoTraining, accept).await;
    assert_eq!(result, Err(OneShotError::NoCandidate));
    assert_eq!(fake.calls(), 0);
}

#[tokio::test]
async fn output_over_the_limit_is_cut_off_and_the_stream_is_dropped() {
    let fake = Fake::new([Step::Endless]);
    let world = World::new(&[("a", "openai", "no_training", Some(fake.clone()))]);
    let result = world
        .run_with("hello", &["a"], NoTraining, 10, None, accept)
        .await;
    assert_eq!(result, Err(OneShotError::TooLong));
    assert_eq!(
        fake.polled.load(Ordering::SeqCst),
        11,
        "stopped at the first excess character"
    );
    assert!(fake.dropped.load(Ordering::SeqCst));
    assert_eq!(world.counters.snapshot().failures["too_long"], 1);
}

#[tokio::test]
async fn output_exactly_at_the_limit_is_kept() {
    let fake = Fake::new([reply("0123456789")]);
    let world = World::new(&[("a", "openai", "no_training", Some(fake))]);
    let output = world
        .run_with("hello", &["a"], NoTraining, 10, None, accept)
        .await
        .unwrap();
    assert_eq!(output.value, "0123456789");
}

#[tokio::test]
async fn the_limit_counts_characters_not_bytes() {
    let fake = Fake::new([reply("あいうえお")]);
    let world = World::new(&[("a", "openai", "no_training", Some(fake))]);
    let output = world
        .run_with("hello", &["a"], NoTraining, 5, None, accept)
        .await
        .unwrap();
    assert_eq!(output.value, "あいうえお");
}

#[tokio::test]
async fn a_tool_call_or_an_approval_request_aborts_the_call() {
    let events = [
        TurnEvent::ToolCall {
            id: "t".into(),
            name: "Bash".into(),
            kind: "execute".into(),
            title: "ls".into(),
            status: "pending".into(),
            input: None,
        },
        TurnEvent::PermissionRequest {
            request_id: "r".into(),
            tool_call_id: "t".into(),
            title: "ls".into(),
            tool_kind: "execute".into(),
            questions: None,
            command: None,
            review: Vec::new(),
            once: false,
        },
        TurnEvent::ToolResult {
            id: "t".into(),
            is_error: false,
            summary: "done".into(),
            output: None,
        },
        TurnEvent::SubagentProgress {
            id: "s".into(),
            alias: "child".into(),
            status: "running".into(),
            summary: None,
            mode: None,
            conversation_key: None,
            compose: None,
        },
    ];
    for event in events {
        let first = Fake::new([Step::Events(vec![
            text("partial"),
            event,
            text("more"),
            done(),
        ])]);
        let second = Fake::new([]);
        let world = World::new(&[
            ("a", "openai", "no_training", Some(first.clone())),
            ("b", "openai", "no_training", Some(second.clone())),
        ]);
        let result = world.run(&["a", "b"], NoTraining, accept).await;
        assert_eq!(result, Err(OneShotError::ToolUse));
        // 次の候補へは進まない。
        assert_eq!(second.calls(), 0);
        assert_eq!(world.counters.snapshot().failures["tool_use"], 1);
    }
}

#[tokio::test]
async fn a_call_that_never_finishes_times_out_and_the_next_candidate_runs() {
    let slow = Fake::new([Step::Hang]);
    let fast = Fake::new([reply("ok")]);
    let world = World::new(&[
        ("slow", "openai", "no_training", Some(slow.clone())),
        ("fast", "openai", "no_training", Some(fast)),
    ]);
    let output = world
        .run_with(
            "hello",
            &["slow", "fast"],
            NoTraining,
            400,
            Some(Duration::from_millis(50)),
            accept,
        )
        .await
        .unwrap();
    assert_eq!(output.connection, "fast");
    assert!(!world.state.oneshot_cooldowns.is_cooling("slow"));
    // 時間切れで、読んでいたストリームは捨てられる (driver が子を片付けられる)。
    assert!(slow.dropped.load(Ordering::SeqCst));
    let all_slow = Fake::new([Step::Hang]);
    let world = World::new(&[("slow", "openai", "no_training", Some(all_slow))]);
    let result = world
        .run_with(
            "hello",
            &["slow"],
            NoTraining,
            400,
            Some(Duration::from_millis(50)),
            accept,
        )
        .await;
    assert_eq!(result, Err(OneShotError::Failed("timeout")));
}

#[tokio::test]
async fn an_empty_answer_fails_with_the_empty_code() {
    let fake = Fake::new([Step::Events(vec![text("  \n"), done()])]);
    let world = World::new(&[("a", "openai", "no_training", Some(fake))]);
    assert_eq!(
        world.run(&["a"], NoTraining, accept).await,
        Err(OneShotError::Failed("empty"))
    );
}

#[tokio::test]
async fn a_retry_verdict_runs_once_more_and_costs_a_second_call() {
    let fake = Fake::new([reply("english"), reply("日本語")]);
    let world = World::new(&[("a", "openai", "no_training", Some(fake.clone()))]);
    let output = world
        .run(&["a"], NoTraining, |output| {
            if output.contains("日本語") {
                Verdict::Accept(output.to_owned())
            } else {
                Verdict::Retry("Write the title in Japanese.".into())
            }
        })
        .await
        .unwrap();
    assert_eq!(output.value, "日本語");
    assert_eq!(fake.calls(), 2);
    assert_eq!(fake.message(0), "hello");
    assert_eq!(fake.message(1), "hello\n\nWrite the title in Japanese.");
    assert_eq!(world.counters.snapshot().calls, 2);
    assert_eq!(world.limits.remaining_at(std::time::Instant::now()), 98);
}

#[tokio::test]
async fn a_second_retry_verdict_is_rejected() {
    let fake = Fake::new([reply("one"), reply("two")]);
    let world = World::new(&[("a", "openai", "no_training", Some(fake.clone()))]);
    let result = world
        .run(&["a"], NoTraining, |_| {
            Verdict::<String>::Retry("again".into())
        })
        .await;
    assert_eq!(result, Err(OneShotError::Rejected("retry")));
    assert_eq!(fake.calls(), 2);
}

#[tokio::test]
async fn a_reject_verdict_stops_without_trying_the_next_candidate() {
    let first = Fake::new([reply("sorry")]);
    let second = Fake::new([]);
    let world = World::new(&[
        ("a", "openai", "no_training", Some(first)),
        ("b", "openai", "no_training", Some(second.clone())),
    ]);
    let result = world
        .run(&["a", "b"], NoTraining, |_| {
            Verdict::<String>::Reject("refusal")
        })
        .await;
    assert_eq!(result, Err(OneShotError::Rejected("refusal")));
    assert_eq!(second.calls(), 0);
    assert_eq!(world.counters.snapshot().failures["refusal"], 1);
}

#[tokio::test]
async fn every_model_call_consumes_the_hourly_budget_before_it_is_sent() {
    // 1 件だけ: 最初の呼び出しは通り、やり直しは Budget で打ち切る。失敗には数えない。
    let fake = Fake::new([reply("english")]);
    let mut world = World::new(&[("a", "openai", "no_training", Some(fake.clone()))]);
    world.limits = Limits::new(2, 1);
    let result = world
        .run(&["a"], NoTraining, |_| {
            Verdict::<String>::Retry("again".into())
        })
        .await;
    assert_eq!(result, Err(OneShotError::Budget));
    assert_eq!(fake.calls(), 1);
    let counters = world.counters.snapshot();
    assert!(counters.failures.is_empty());
    assert_eq!(counters.skipped["budget"], 1);

    // 次の候補への移動も 1 件を消費する。2 件目が取れなければ送らない。
    let (first, second) = (Fake::new([failure("provider_error")]), Fake::new([]));
    let mut world = World::new(&[
        ("a", "openai", "no_training", Some(first.clone())),
        ("b", "openai", "no_training", Some(second.clone())),
    ]);
    world.limits = Limits::new(2, 1);
    let result = world.run(&["a", "b"], NoTraining, accept).await;
    assert_eq!(result, Err(OneShotError::Budget));
    assert_eq!((first.calls(), second.calls()), (1, 0));

    // 候補が全部外れたときは何も消費しない。
    let world = World::new(&[("a", "openai", "trains", None)]);
    let _ = world.run(&["a"], NoTraining, accept).await;
    assert_eq!(world.limits.remaining_at(std::time::Instant::now()), 100);
}

#[tokio::test]
async fn an_exhausted_budget_sends_nothing() {
    let fake = Fake::new([]);
    let mut world = World::new(&[("a", "openai", "no_training", Some(fake.clone()))]);
    world.limits = Limits::new(2, 1);
    assert!(world.limits.try_consume());
    assert_eq!(
        world.run(&["a"], NoTraining, accept).await,
        Err(OneShotError::Budget)
    );
    assert_eq!(fake.calls(), 0);
}

#[test]
fn the_hourly_budget_slides_and_the_slots_are_the_callers() {
    let limits = Limits::new(2, 3);
    let start = std::time::Instant::now();
    assert!(limits.try_consume_at(start));
    assert!(limits.try_consume_at(start + Duration::from_secs(10)));
    assert!(limits.try_consume_at(start + Duration::from_secs(20)));
    assert!(!limits.try_consume_at(start + Duration::from_secs(30)));
    assert_eq!(limits.remaining_at(start + Duration::from_secs(30)), 0);
    // 最初の 1 件が窓から出ると 1 件戻る。
    assert!(limits.try_consume_at(start + Duration::from_secs(3600)));
    assert!(!limits.try_consume_at(start + Duration::from_secs(3601)));
    limits.set_per_hour(10);
    assert!(limits.try_consume_at(start + Duration::from_secs(3602)));

    let (a, b) = (limits.try_acquire_slot(), limits.try_acquire_slot());
    assert!(a.is_some() && b.is_some());
    assert!(limits.try_acquire_slot().is_none());
    drop(a);
    assert!(limits.try_acquire_slot().is_some());
}

#[tokio::test]
async fn an_output_that_changes_under_redaction_is_dropped_before_the_use_sees_it() {
    // (出力, 既知の値に当たるか)。形だけの一致は SecretShape、既知の値は Secret。
    for (leaked, known) in [
        (concat!("sk-ant-", "api03-abcdefghijklmnop"), false),
        ("Bearer abcdefghijklmnopqrstuvwx", false),
        (
            concat!(
                "-----BEGIN ",
                "PRIVATE KEY-----\nMIIB\n-----END PRIVATE KEY-----"
            ),
            false,
        ),
        ("sk-test-key-value", true), // 接続の鍵そのもの
    ] {
        let fake = Fake::new([reply(&format!("token {leaked}"))]);
        let world = World::new(&[("a", "openai", "no_training", Some(fake))]);
        let seen = Arc::new(AtomicBool::new(false));
        let flag = seen.clone();
        let result = world
            .run(&["a"], NoTraining, move |output| {
                flag.store(true, Ordering::SeqCst);
                Verdict::Accept(output.to_owned())
            })
            .await;
        let (error, code) = if known {
            (OneShotError::Secret, "secret")
        } else {
            (OneShotError::SecretShape, "secret_shape")
        };
        assert_eq!(result, Err(error), "{leaked}");
        assert!(!seen.load(Ordering::SeqCst), "validate saw {leaked}");
        assert_eq!(world.counters.snapshot().failures[code], 1);
    }
}

#[tokio::test]
async fn a_secret_store_value_is_redacted_from_input_and_output() {
    let fake = Fake::new([reply("fine"), reply("echo very-private-store-value")]);
    let world = World::with_secrets(
        &[("a", "openai", "no_training", Some(fake.clone()))],
        &[("db", "very-private-store-value")],
        "",
    );
    let input = concat!(
        "use very-private-store-value and sk-ant-",
        "api03-abcdefghijklmnop"
    );
    world
        .run_with(input, &["a"], NoTraining, 400, None, accept)
        .await
        .unwrap();
    let sent = fake.message(0);
    assert!(!sent.contains("very-private-store-value"), "{sent}");
    assert!(!sent.contains("sk-ant-api03"), "{sent}");
    assert!(sent.contains("[REDACTED]"));
    assert_eq!(
        world.run(&["a"], NoTraining, accept).await,
        Err(OneShotError::Secret)
    );
}

#[tokio::test]
async fn another_purpose_with_another_prompt_and_result_type_works() {
    #[derive(Debug, PartialEq, Eq)]
    enum Judgement {
        Allow,
        Deny,
        Unsure,
    }
    let fake = Fake::new([reply("ALLOW")]);
    let world = World::new(&[("a", "openai", "no_training", Some(fake.clone()))]);
    let output = world
        .run(&["a"], NoTraining, |output| match output.trim() {
            "ALLOW" => Verdict::Accept(Judgement::Allow),
            "DENY" => Verdict::Accept(Judgement::Deny),
            "UNSURE" => Verdict::Accept(Judgement::Unsure),
            _ => Verdict::Reject("format"),
        })
        .await
        .unwrap();
    assert_eq!(output.value, Judgement::Allow);
    assert_eq!(
        fake.request(0).system_prompt.as_deref(),
        Some("SYSTEM PROMPT")
    );
}

#[tokio::test]
async fn the_session_cache_is_neither_read_nor_written() {
    let fake = Fake::new([reply("one"), reply("two")]);
    let world = World::new(&[("a", "openai", "no_training", Some(fake.clone()))]);
    // 偽の driver が呼ばれた時点で、その会話キーに古い再開 id が入っている状態にする。
    // `done()` は別の session id を返すので、書き込みがあれば上書きされて変わる。
    *fake.plant.lock().unwrap() = Some(world.state.runtime.sessions.clone());
    for _ in 0..2 {
        world.run(&["a"], NoTraining, accept).await.unwrap();
    }
    for index in 0..2 {
        let req = fake.request(index);
        assert_eq!(req.resume_session_id, None);
        assert!(req.fork_from.is_none());
        assert_eq!(
            world
                .state
                .runtime
                .sessions
                .get(&req.conversation_key)
                .as_deref(),
            Some("stale"),
            "the session id from `Done` was written to the cache"
        );
    }
    // 会話キーは呼び出しごとに別で、前回の session id を引き継がない。
    assert_ne!(
        fake.request(0).conversation_key,
        fake.request(1).conversation_key
    );
}

#[tokio::test]
async fn the_request_is_toolless_deny_all_and_runs_in_a_throwaway_directory() {
    let fake = Fake::new([reply("ok")]);
    let world = World::new(&[("a", "openai", "no_training", Some(fake.clone()))]);
    world.run(&["a"], NoTraining, accept).await.unwrap();
    let req = fake.request(0);
    assert_eq!(req.oneshot, Some(OneShotControl));
    assert_eq!(req.approval, deny_all_approval());
    let TurnApproval::Policy(policy) = req.approval else {
        panic!("policy approval")
    };
    assert_eq!(policy.ceiling, Surface::Read);
    assert!(!policy.provider_auto);
    assert!(
        [
            policy.rules.read,
            policy.rules.edit,
            policy.rules.execute,
            policy.rules.other
        ]
        .iter()
        .all(|rule| *rule == Rule::Deny)
    );
    assert!(req.approvals.is_none());
    assert!(req.mcps.is_empty());
    assert!(req.read_only_mounts.is_empty());
    assert!(req.claude_tools.is_none() && req.claude_disallowed_tools.is_empty());
    assert!(req.claude_config_dir.is_none());
    assert_eq!(req.reasoning_effort, None);
    assert_eq!(req.system_prompt.as_deref(), Some("SYSTEM PROMPT"));
    assert_eq!(req.resolved_secret.as_deref(), Some("sk-test-key-value"));
    assert_eq!(req.timeout_seconds, 30);
    // 作業フォルダは OS の一時領域の空フォルダで、終わると消える。
    let cwd = std::path::PathBuf::from(req.cwd.unwrap());
    assert!(fake.seen.lock().unwrap()[0].cwd_empty_dir);
    assert!(cwd.starts_with(std::env::temp_dir()), "{cwd:?}");
    assert!(!cwd.exists(), "the working directory was left behind");
}

#[tokio::test]
async fn the_working_directory_is_removed_after_a_failure_too() {
    let fake = Fake::new([failure("provider_error")]);
    let world = World::new(&[("a", "openai", "no_training", Some(fake.clone()))]);
    assert!(world.run(&["a"], NoTraining, accept).await.is_err());
    assert!(!std::path::Path::new(&fake.request(0).cwd.unwrap()).exists());
}

#[test]
fn isolation_is_for_cli_connections_that_may_train_or_are_isolated() {
    let connection = |yaml: &str| -> Connection { serde_yaml_ng::from_str(yaml).unwrap() };
    let cases = [
        (
            "{driver: claude, on: local, auth: {kind: subscription}}",
            false,
        ),
        (
            "{driver: claude, on: isolated, auth: {kind: subscription}}",
            true,
        ),
        (
            "{driver: claude, on: local, data_policy: trains, auth: {kind: subscription}}",
            true,
        ),
        (
            "{driver: claude, on: local, data_policy: unknown, auth: {kind: subscription}}",
            true,
        ),
        (
            "{driver: openai, on: local, data_policy: trains, auth: {kind: local_llm, base_url: 'http://localhost:1/v1'}}",
            false,
        ),
    ];
    for (yaml, expected) in cases {
        assert_eq!(needs_isolation(&connection(yaml)), expected, "{yaml}");
    }
}

#[tokio::test]
async fn a_cli_connection_that_may_train_runs_isolated() {
    let fake = Fake::new([reply("ok"), reply("ok")]);
    let world = World::new(&[
        ("safe", "claude", "no_training", Some(fake.clone())),
        ("trains", "claude", "trains", Some(fake.clone())),
    ]);
    world.run(&["safe"], Unknown, accept).await.unwrap();
    world.run(&["trains"], Unknown, accept).await.unwrap();
    assert!(!fake.request(0).isolated);
    assert!(fake.request(1).isolated);
    assert_eq!(fake.request(0).timeout_seconds, 60);
}

#[tokio::test]
async fn an_isolated_cli_connection_is_skipped_where_isolation_is_unavailable() {
    // 隔離できる環境では何も試さない (差し替えた driver が無いと本物の `claude` を起動してしまう)。
    if kotoyose_runtime::isolation::bwrap_available() {
        return;
    }
    let world = World::new(&[("trains", "claude", "trains", None)]);
    let result = world.run(&["trains"], Unknown, accept).await;
    assert_eq!(result, Err(OneShotError::NoCandidate));
    assert_eq!(world.counters.snapshot().skipped["isolation"], 1);
}

#[tokio::test]
async fn a_resting_key_is_avoided_using_the_canonical_model_ref() {
    let fake = Fake::new([reply("ok"), reply("ok")]);
    let mut world = World::with_secrets(
        &[],
        &[
            ("key-one", "value-of-key-one-xx"),
            ("key-two", "value-of-key-two-xx"),
        ],
        "  pooled:\n    driver: claude\n    provider: anthropic\n    on: local\n    auth:\n      kind: api_key\n      base_url: 'https://example.invalid'\n      keys:\n        - {name: one, secret: key-one}\n        - {name: two, secret: key-two}\n",
    );
    // 偽の driver を差した状態に組み直す (設定と Secret store は同じもの)。
    let config = world.state.config.read().await.clone();
    let store = SecretStore::new(world._dir.path().join("secrets.json"), [7; 32]);
    world.state = AppState::with_drivers(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("u", Some("p".into())),
        Some(store),
        HashMap::from([("pooled".to_owned(), fake.clone() as Arc<dyn AgentDriver>)]),
    );
    // `anthropic` は `claude` に正規化される。休みの鍵はその形でしか一致しない。
    let rest =
        |key: &str| kotoyose_domain::resolve::key_cooldown_key("claude/m", "pooled", Some(key));
    let resting = || PoolRuntimeState {
        cooldown_until: Some(chrono::Utc::now() + chrono::Duration::minutes(10)),
        ..Default::default()
    };
    world
        .state
        .pool_state
        .write()
        .await
        .insert(rest("one"), resting());
    world.run(&["pooled"], NoTraining, accept).await.unwrap();
    assert_eq!(
        fake.request(0).resolved_secret.as_deref(),
        Some("value-of-key-two-xx")
    );

    // 全部休みなら、その候補は飛ばして何も送らない。
    world
        .state
        .pool_state
        .write()
        .await
        .insert(rest("two"), resting());
    assert_eq!(
        world.run(&["pooled"], NoTraining, accept).await,
        Err(OneShotError::NoCandidate)
    );
    assert_eq!(fake.calls(), 1);
    assert_eq!(world.counters.snapshot().skipped["key"], 1);
}

#[test]
fn counters_accumulate_codes_and_tokens() {
    let counters = Counters::default();
    counters.call();
    counters.success();
    counters.failure("timeout");
    counters.failure("timeout");
    counters.cooled("auth");
    counters.skipped("policy");
    counters.tokens(10, 3);
    counters.tokens(5, 1);
    let snapshot = counters.snapshot();
    assert_eq!((snapshot.calls, snapshot.successes), (1, 1));
    assert_eq!(snapshot.failures["timeout"], 2);
    assert_eq!(snapshot.cooled["auth"], 1);
    assert_eq!(snapshot.skipped["policy"], 1);
    assert_eq!((snapshot.input_tokens, snapshot.output_tokens), (15, 4));
}

#[tokio::test]
async fn usage_events_feed_the_token_counters() {
    let usage = |completion_tokens| TurnEvent::Usage {
        prompt_tokens: 12,
        completion_tokens,
        cache_read_tokens: 0,
        input_includes_cache: false,
        cache_read_unknown: false,
        cache_write_tokens: 0,
        cost_usd: None,
        context_tokens: None,
        context_window: None,
        generation_ms: None,
        generation_tokens: None,
        rate_source: None,
    };
    // `Usage` は累計なので、出し直されても最後の値だけを数える。
    let fake = Fake::new([Step::Events(vec![text("ok"), usage(2), usage(3), done()])]);
    let world = World::new(&[("a", "openai", "no_training", Some(fake))]);
    world.run(&["a"], NoTraining, accept).await.unwrap();
    let snapshot = world.counters.snapshot();
    assert_eq!((snapshot.input_tokens, snapshot.output_tokens), (12, 3));
    assert_eq!((snapshot.calls, snapshot.successes), (1, 1));
}

#[test]
fn error_codes_are_stable_and_skips_are_not_failures() {
    assert_eq!(OneShotError::NoCandidate.code(), "no_candidate");
    assert_eq!(OneShotError::Budget.code(), "budget");
    assert_eq!(OneShotError::Rejected("language").code(), "language");
    assert_eq!(OneShotError::Failed("auth").code(), "auth");
    assert!(!OneShotError::NoCandidate.counts_as_failure());
    assert!(!OneShotError::Budget.counts_as_failure());
    assert!(OneShotError::ToolUse.counts_as_failure());
    assert!(OneShotError::Secret.counts_as_failure());
    assert!(OneShotError::SecretShape.counts_as_failure());
    assert_eq!(OneShotError::Secret.code(), "secret");
    assert_eq!(OneShotError::SecretShape.code(), "secret_shape");
}
