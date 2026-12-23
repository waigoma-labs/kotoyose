//! タイトル生成の起点 (`start_if_first`) の試験。偽の driver をタイトル用の接続へ差し、
//! 送った入力・呼ばれた回数・保存の結果を確かめる。
use super::*;
use crate::{AdminAuthConfig, turns::TurnMeta};
use async_trait::async_trait;
use kotoyose_domain::{ConfigV2, SourceRun, TurnEvent};
use kotoyose_protocol::MessageContent;
use kotoyose_runtime::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
use kotoyose_storage::{InteractionRecord, RuntimeCompletion, StoragePool};
use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
    time::Duration,
};
use tokio::sync::Notify;

const KEY: &str = "conversation";

/// タイトル用の接続に差す偽の driver。
#[derive(Default)]
struct Titler {
    replies: Mutex<VecDeque<Reply>>,
    seen: Mutex<Vec<TurnRequest>>,
    /// Some の間は、応答を返す前にここで待つ。
    gate: Mutex<Option<Arc<Notify>>>,
}

#[derive(Clone)]
enum Reply {
    Text(&'static str),
    Fail,
}

impl Titler {
    fn new(replies: impl IntoIterator<Item = Reply>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into_iter().collect()),
            ..Self::default()
        })
    }

    fn gated(self: &Arc<Self>) -> Arc<Notify> {
        let gate = Arc::new(Notify::new());
        *self.gate.lock().unwrap() = Some(gate.clone());
        gate
    }

    fn calls(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    fn input(&self, index: usize) -> String {
        match &self.seen.lock().unwrap()[index].messages[0].content {
            MessageContent::Text(text) => text.clone(),
            MessageContent::Parts(_) => unreachable!("text only"),
        }
    }
}

#[async_trait]
impl AgentDriver for Titler {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        self.seen.lock().unwrap().push(req);
        let gate = self.gate.lock().unwrap().clone();
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected title request");
        Ok(Box::pin(async_stream::stream! {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            match reply {
                Reply::Text(text) => {
                    yield TurnEvent::TextDelta { text: text.into(), block: None };
                    yield TurnEvent::Done { runtime_session_id: None, finish_reason: "stop".into() };
                }
                Reply::Fail => yield TurnEvent::Error {
                    code: "internal".into(),
                    message: "private diagnostics".into(),
                    retryable: false,
                },
            }
        }))
    }
}

fn connection(policy: &str) -> String {
    format!(
        "{{driver: openai, on: local, data_policy: {policy}, auth: {{kind: local_llm, base_url: 'http://localhost:9'}}}}"
    )
}

/// タイトル用に使う接続の組。`(名前, data_policy, 偽の driver)`。候補は並びの順。
struct World {
    state: Arc<AppState>,
    /// この世界の会話キー。共有の DB に流すときは一意にする。
    key: String,
    _dir: Option<tempfile::TempDir>,
}

impl World {
    fn new(titlers: &[(&str, &str, Arc<Titler>)]) -> Self {
        Self::with_settings(titlers, "")
    }

    fn with_settings(titlers: &[(&str, &str, Arc<Titler>)], extra_settings: &str) -> Self {
        Self::build(titlers, extra_settings, StoragePool::memory(), &[], KEY)
    }

    /// Secret store に `(名前, 値)` を入れた世界。
    fn with_secrets(titlers: &[(&str, &str, Arc<Titler>)], secrets: &[(&str, &str)]) -> Self {
        Self::build(titlers, "", StoragePool::memory(), secrets, KEY)
    }

    /// 指定の記憶先 (PG など) と会話キーの世界。
    fn on_pool(titlers: &[(&str, &str, Arc<Titler>)], pool: StoragePool, key: &str) -> Self {
        Self::build(titlers, "", pool, &[], key)
    }

    fn build(
        titlers: &[(&str, &str, Arc<Titler>)],
        extra_settings: &str,
        pool: StoragePool,
        secrets: &[(&str, &str)],
        key: &str,
    ) -> Self {
        let mut yaml = String::from("version: 2\nconnections:\n");
        let mut drivers: HashMap<String, Arc<dyn AgentDriver>> = HashMap::new();
        for (name, policy, driver) in titlers {
            yaml.push_str(&format!("  {name}: {}\n", connection(policy)));
            drivers.insert((*name).to_owned(), driver.clone());
        }
        yaml.push_str("settings:\n  title_generation:\n    candidates:\n");
        for (name, ..) in titlers {
            yaml.push_str(&format!("      - {{connection: {name}, model: m}}\n"));
        }
        yaml.push_str(extra_settings);
        let config = ConfigV2::from_yaml_str(&yaml).unwrap_or_else(|error| panic!("{error}"));
        let (dir, store) = if secrets.is_empty() {
            (None, None)
        } else {
            let dir = tempfile::tempdir().unwrap();
            let store =
                kotoyose_storage::SecretStore::new(dir.path().join("secrets.json"), [7; 32]);
            for (name, value) in secrets {
                store.set(name, value, None).unwrap();
            }
            (Some(dir), Some(store))
        };
        Self {
            state: AppState::with_drivers(
                config,
                None,
                pool,
                AdminAuthConfig::new("admin", None),
                store,
                drivers,
            ),
            key: key.to_owned(),
            _dir: dir,
        }
    }

    /// 候補なしの設定。
    fn without_candidates() -> Self {
        let config = ConfigV2::from_yaml_str("version: 2\n").unwrap();
        Self {
            state: AppState::with_drivers(
                config,
                None,
                StoragePool::memory(),
                AdminAuthConfig::new("admin", None),
                None,
                HashMap::new(),
            ),
            key: KEY.to_owned(),
            _dir: None,
        }
    }
}

/// turn の種類。
#[derive(Clone, Copy)]
struct Turn {
    owner: &'static str,
    origin_child: bool,
    wake: bool,
    failed: bool,
    prompt: &'static str,
    response: &'static str,
    /// 動かした接続の policy。
    policy: Option<DataPolicy>,
    /// 行に残す接続の policy (`run_connection`)。失敗した turn の依頼を使うかの判定に使う。
    recorded: Option<DataPolicy>,
}

impl Turn {
    fn new() -> Self {
        Self {
            owner: ADMIN_OWNER,
            origin_child: false,
            wake: false,
            failed: false,
            prompt: "How do I write axum middleware?",
            response: "Use a tower layer.",
            policy: Some(DataPolicy::NoTraining),
            recorded: None,
        }
    }
}

impl World {
    /// 1 turn を保存して完了させ、`start_if_first` を呼ぶ。保存した行の id を返す。
    async fn complete(&self, turn: Turn) -> i64 {
        let state = &self.state;
        let mut metadata = serde_json::json!({});
        if turn.origin_child {
            metadata["agent_origin"] = "subagent".into();
        }
        if turn.wake {
            metadata[kotoyose_storage::meta::TURN_ORIGIN] = "wake".into();
        }
        if let Some(policy) = turn.recorded {
            metadata["run_connection"] = serde_json::json!({
                "connection": "source", "provider": "openai", "data_policy": policy,
            });
        }
        let id = state
            .sessions
            .record_received(InteractionRecord {
                conversation_key: Some(self.key.clone()),
                api_key_name: Some(turn.owner.into()),
                prompt: turn.prompt.into(),
                metadata,
                // 同じ時刻なら id で決まるが、順序を明示する。
                received_at: chrono::Utc::now(),
                ..Default::default()
            })
            .await
            .unwrap();
        if turn.failed {
            state.sessions.record_failed(id, "failed").await.unwrap();
        } else {
            state
                .sessions
                .record_live_completion_with_reference(
                    id,
                    turn.response,
                    None,
                    None,
                    RuntimeCompletion {
                        session_id: None,
                        turn_ref: None,
                    },
                )
                .await
                .unwrap();
        }
        let lease = state.turns.reserve(turn.owner, &self.key).unwrap();
        let live = state.turns.start_reserved(
            TurnMeta {
                owner: turn.owner.into(),
                conversation_key: self.key.clone(),
                interaction_id: id,
                model: "m".into(),
                request_id: "r".into(),
                context_breakdown: None,
                requested_pool: None,
                origin_child: turn.origin_child,
                turn_settings: None,
                turn_origin: turn.wake.then_some("wake"),
                wake_notices: None,
                queued: None,
                attached_files: None,
            },
            lease,
            |_, _| Box::pin(futures_util::stream::empty()),
        );
        live.wait_end().await;
        // `persist` は失敗した turn では `start_if_first` を呼ばない。
        if !turn.failed {
            start_if_first(
                &self.state,
                live.clone(),
                id,
                turn.policy.map(|policy| ("source".to_owned(), policy)),
            )
            .await;
        }
        id
    }

    /// 切り離したジョブが終わる (印が外れる) まで待つ。
    async fn settle(&self) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while self.state.title_jobs.is_pending(&self.key) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the title job finishes");
    }

    async fn view(&self) -> (Option<String>, AutoTitleState) {
        auto_title_view(&self.state, &self.key).await.unwrap()
    }

    async fn row(&self) -> Option<kotoyose_storage::AutoTitle> {
        self.state.sessions.get_auto_title(&self.key).await.unwrap()
    }
}

#[tokio::test]
async fn the_first_completed_turn_gets_a_title() {
    let titler = Titler::new([Reply::Text("<title>Axum middleware</title>")]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 1);
    assert_eq!(
        world.view().await,
        (Some("Axum middleware".into()), AutoTitleState::Done)
    );
    let row = world.row().await.unwrap();
    assert_eq!(row.connection.as_deref(), Some("titler"));
    assert_eq!(row.model.as_deref(), Some("m"));
    let sent = titler.input(0);
    assert!(sent.contains("How do I write axum middleware?"));
    assert!(sent.contains("Use a tower layer."));
}

#[tokio::test]
async fn the_state_is_pending_as_soon_as_the_trigger_returns_and_done_later() {
    let titler = Titler::new([Reply::Text("<title>Axum middleware</title>")]);
    let gate = titler.gated();
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    assert_eq!(world.view().await, (None, AutoTitleState::Pending));
    gate.notify_one();
    world.settle().await;
    assert_eq!(world.view().await.1, AutoTitleState::Done);
}

#[tokio::test]
async fn a_second_turn_does_not_call_the_model() {
    let titler = Titler::new([Reply::Text("<title>First</title>")]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    world.settle().await;
    world.complete(Turn::new()).await;
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 1);
}

#[tokio::test]
async fn wake_child_and_other_owner_turns_do_not_start_a_title() {
    let titler = Titler::new([]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    for turn in [
        Turn {
            wake: true,
            ..Turn::new()
        },
        Turn {
            origin_child: true,
            ..Turn::new()
        },
        Turn {
            owner: "someone-else",
            ..Turn::new()
        },
    ] {
        world.complete(turn).await;
    }
    assert_eq!(titler.calls(), 0);
    assert_eq!(world.view().await.1, AutoTitleState::None);
}

#[tokio::test]
async fn a_failed_turn_does_not_start_a_title_and_the_next_completed_one_is_the_first() {
    let titler = Titler::new([Reply::Text("<title>Second turn title</title>")]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world
        .complete(Turn {
            failed: true,
            ..Turn::new()
        })
        .await;
    assert_eq!(titler.calls(), 0);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 1);
    assert_eq!(world.view().await.1, AutoTitleState::Done);
}

#[tokio::test]
async fn a_wake_turn_before_the_real_first_turn_is_not_counted() {
    let titler = Titler::new([Reply::Text("<title>Title</title>")]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world
        .complete(Turn {
            wake: true,
            ..Turn::new()
        })
        .await;
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 1);
}

#[tokio::test]
async fn a_manual_title_or_an_existing_row_stops_it() {
    let titler = Titler::new([]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    let first = Turn::new();
    // 最初の turn の前に手動タイトルが付いた会話 (行は turn を保存してから書く)。
    world
        .state
        .sessions
        .set_session_title(KEY, Some("mine"))
        .await
        .unwrap();
    world.complete(first).await;
    assert_eq!(titler.calls(), 0);
    assert!(world.row().await.is_none());
}

#[tokio::test]
async fn nothing_happens_without_candidates_or_when_disabled() {
    let world = World::without_candidates();
    world.complete(Turn::new()).await;
    assert_eq!(world.view().await.1, AutoTitleState::None);
    assert!(!world.state.title_jobs.is_not_first(KEY));

    let titler = Titler::new([]);
    let world = World::with_settings(
        &[("titler", "no_training", titler.clone())],
        "    enabled: false\n",
    );
    world.complete(Turn::new()).await;
    assert_eq!(titler.calls(), 0);
    assert_eq!(world.view().await.1, AutoTitleState::None);
}

// ---- policy ----

#[tokio::test]
async fn a_connection_that_may_train_receives_nothing_for_a_conversation_that_may_not() {
    let trains = Titler::new([]);
    let world = World::new(&[("trains", "training_allowed", trains.clone())]);
    world.complete(Turn::new()).await;
    assert_eq!(trains.calls(), 0);
    assert_eq!(world.view().await.1, AutoTitleState::None);
    assert!(world.row().await.is_none());
    assert!(world.state.title_jobs.failure(KEY).is_none());
    // 見送った会話は、2 つ目の turn でもさかのぼらない。
    world.complete(Turn::new()).await;
    assert_eq!(trains.calls(), 0);
}

#[tokio::test]
async fn the_source_policy_decides_which_candidates_are_used() {
    let strict = Titler::new([Reply::Text("<title>Strict title</title>")]);
    let open = Titler::new([]);
    let world = World::new(&[
        ("open", "training_allowed", open.clone()),
        ("strict", "no_training", strict.clone()),
    ]);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(open.calls(), 0, "the looser connection is skipped");
    assert_eq!(strict.calls(), 1);
    assert_eq!(world.view().await.1, AutoTitleState::Done);
}

#[tokio::test]
async fn a_conversation_that_may_train_may_use_a_connection_that_may_train() {
    let open = Titler::new([Reply::Text("<title>Open title</title>")]);
    let world = World::new(&[("open", "training_allowed", open.clone())]);
    world
        .complete(Turn {
            policy: Some(DataPolicy::TrainingAllowed),
            ..Turn::new()
        })
        .await;
    world.settle().await;
    assert_eq!(open.calls(), 1);
}

#[tokio::test]
async fn an_unknown_source_route_is_treated_as_no_training() {
    let open = Titler::new([]);
    let world = World::new(&[("open", "training_allowed", open.clone())]);
    world
        .complete(Turn {
            policy: None,
            ..Turn::new()
        })
        .await;
    assert_eq!(open.calls(), 0);
}

fn handoff(
    turns_total: usize,
    origins: &[Option<&str>],
    runs: &[(Option<&str>, Option<DataPolicy>)],
) -> HandoffRecord {
    HandoffRecord {
        kept: None,
        kept_truncated: false,
        fork_from: None,
        fork_driver: None,
        kind: Default::default(),
        mode: Default::default(),
        cut_before: None,
        cut_preview: None,
        source_session: "origin".into(),
        source_owner: None,
        source_provider: None,
        source_runtime_session_id: None,
        from: "A".into(),
        to: "B".into(),
        tail: String::new(),
        tail_bytes: 0,
        turns_included: turns_total,
        turns_total,
        file: None,
        file_reason: None,
        origins: origins.iter().map(|o| o.map(str::to_owned)).collect(),
        source_runs: runs
            .iter()
            .map(|(origin, policy)| {
                (
                    origin.map(str::to_owned),
                    policy.map(|data_policy| SourceRun {
                        provider: "openai".into(),
                        data_policy,
                    }),
                )
            })
            .collect(),
        training_consent: Vec::new(),
        cwd: None,
        place: "local".into(),
        created_at: chrono::Utc::now(),
    }
}

async fn forked_call_count(
    record: Option<HandoffRecord>,
    own: Option<DataPolicy>,
    titler_policy: &str,
) -> usize {
    let titler = Titler::new([Reply::Text("<title>Forked title</title>")]);
    let world = World::new(&[("titler", titler_policy, titler.clone())]);
    if let Some(record) = record {
        assert!(
            world
                .state
                .sessions
                .insert_handoff(KEY, ADMIN_OWNER, record)
                .await
                .unwrap()
        );
    }
    world
        .complete(Turn {
            policy: own,
            ..Turn::new()
        })
        .await;
    world.settle().await;
    titler.calls()
}

#[tokio::test]
async fn a_forked_conversation_takes_the_strictest_source() {
    use DataPolicy::{NoTraining, TrainingAllowed};
    // 自分は TrainingAllowed でも、元の turn に NoTraining があれば NoTraining。
    let mixed = handoff(
        2,
        &[Some("a")],
        &[
            (Some("a"), Some(TrainingAllowed)),
            (Some("b"), Some(NoTraining)),
        ],
    );
    assert_eq!(
        forked_call_count(
            Some(mixed.clone()),
            Some(TrainingAllowed),
            "training_allowed"
        )
        .await,
        0
    );
    assert_eq!(
        forked_call_count(Some(mixed), Some(TrainingAllowed), "no_training").await,
        1
    );
    // 不明な行 (run が None) は NoTraining。
    let unknown = handoff(
        1,
        &[None],
        &[(None, None), (Some("x"), Some(TrainingAllowed))],
    );
    assert_eq!(
        forked_call_count(Some(unknown), Some(TrainingAllowed), "training_allowed").await,
        0
    );
    // 全部 TrainingAllowed なら TrainingAllowed の接続へ送れる。
    let loose = handoff(1, &[Some("a")], &[(Some("a"), Some(TrainingAllowed))]);
    assert_eq!(
        forked_call_count(Some(loose), Some(TrainingAllowed), "training_allowed").await,
        1
    );
}

#[tokio::test]
async fn an_old_handoff_record_without_source_runs_is_no_training() {
    use DataPolicy::TrainingAllowed;
    let old = handoff(3, &[Some("a")], &[]);
    assert_eq!(
        forked_call_count(Some(old), Some(TrainingAllowed), "training_allowed").await,
        0
    );
}

#[tokio::test]
async fn a_handoff_record_with_nothing_handed_over_counts_as_none() {
    use DataPolicy::TrainingAllowed;
    let empty = handoff(0, &[], &[]);
    assert_eq!(
        forked_call_count(Some(empty), Some(TrainingAllowed), "training_allowed").await,
        1
    );
}

// ---- limits ----

#[tokio::test]
async fn a_skip_for_a_missing_slot_is_never_made_up_later() {
    let titler = Titler::new([Reply::Text("<title>Late</title>")]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    let held: Vec<_> = (0..CONCURRENCY)
        .map(|_| world.state.title_limits.try_acquire_slot().unwrap())
        .collect();
    world.complete(Turn::new()).await;
    assert_eq!(titler.calls(), 0);
    assert!(!world.state.title_jobs.is_pending(KEY));
    drop(held);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 0, "the second turn is not the first");
    assert!(world.row().await.is_none());
}

#[tokio::test]
async fn an_exhausted_hourly_budget_skips_without_a_trace() {
    let titler = Titler::new([]);
    let world = World::with_settings(
        &[("titler", "no_training", titler.clone())],
        "    max_per_hour: 1\n",
    );
    world.state.title_limits.set_per_hour(1);
    assert!(world.state.title_limits.try_consume());
    world.complete(Turn::new()).await;
    assert_eq!(titler.calls(), 0);
    assert!(!world.state.title_jobs.is_pending(KEY));
    assert!(world.state.title_jobs.failure(KEY).is_none());
}

#[tokio::test]
async fn a_second_job_for_the_same_conversation_is_not_started_while_one_runs() {
    let titler = Titler::new([Reply::Text("<title>One</title>")]);
    let gate = titler.gated();
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    world.complete(Turn::new()).await;
    gate.notify_one();
    world.settle().await;
    assert_eq!(titler.calls(), 1);
}

// ---- failures ----

#[tokio::test]
async fn failures_are_retried_on_the_next_turns_and_stop_after_three() {
    let titler = Titler::new([Reply::Fail, Reply::Fail, Reply::Fail]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(world.state.title_jobs.failure(KEY).unwrap().count, 1);
    assert_eq!(world.view().await.1, AutoTitleState::None);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(world.state.title_jobs.failure(KEY).unwrap().count, 2);
    assert!(world.row().await.is_none());
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 3);
    let row = world.row().await.expect("a final failure is stored");
    assert_eq!(row.state, AutoTitleStatus::Failed);
    assert_eq!(row.error.as_deref(), Some("http"));
    assert_eq!(world.view().await, (None, AutoTitleState::Failed));
    // 以降は動かない。
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 3);
}

#[tokio::test]
async fn a_retry_succeeds_using_the_first_turn_not_the_current_one() {
    let titler = Titler::new([Reply::Fail, Reply::Text("<title>Recovered</title>")]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world
        .complete(Turn {
            prompt: "FIRST-PROMPT",
            response: "FIRST-REPLY",
            ..Turn::new()
        })
        .await;
    world.settle().await;
    world
        .complete(Turn {
            prompt: "SECOND-PROMPT",
            response: "SECOND-REPLY",
            ..Turn::new()
        })
        .await;
    world.settle().await;
    assert_eq!(titler.calls(), 2);
    let retry = titler.input(1);
    assert!(retry.contains("FIRST-PROMPT"), "{retry}");
    assert!(!retry.contains("SECOND-PROMPT"), "{retry}");
    assert_eq!(world.view().await.1, AutoTitleState::Done);
}

#[tokio::test]
async fn a_retry_reuses_the_stored_source_policy_instead_of_recomputing_it() {
    let open = Titler::new([]);
    let strict = Titler::new([Reply::Fail, Reply::Text("<title>Strict</title>")]);
    let world = World::new(&[
        ("open", "training_allowed", open.clone()),
        ("strict", "no_training", strict.clone()),
    ]);
    world.complete(Turn::new()).await;
    world.settle().await;
    // 2 つ目の turn の接続が TrainingAllowed でも、最初に決めた NoTraining を使う。
    world
        .complete(Turn {
            policy: Some(DataPolicy::TrainingAllowed),
            ..Turn::new()
        })
        .await;
    world.settle().await;
    assert_eq!(open.calls(), 0);
    assert_eq!(strict.calls(), 2);
    assert_eq!(world.view().await.1, AutoTitleState::Done);
}

#[tokio::test]
async fn a_title_that_only_looks_like_a_token_is_a_normal_failure_counted_to_three() {
    // 英語の題に token の形 (`sk-learn`) が入っても、既知の値ではないので通常の失敗。3 回まで数える。
    let titler = Titler::new([
        Reply::Text("<title>Fix sk-learn import</title>"),
        Reply::Text("<title>Fix sk-learn import</title>"),
        Reply::Text("<title>Fix sk-learn import</title>"),
        Reply::Text("<title>Never used</title>"),
    ]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert!(
        world.row().await.is_none(),
        "not final after one shape-only hit"
    );
    assert_eq!(world.state.title_jobs.failure(KEY).unwrap().count, 1);
    world.complete(Turn::new()).await;
    world.settle().await;
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 3);
    let row = world.row().await.expect("final after three");
    assert_eq!(row.state, AutoTitleStatus::Failed);
    assert_eq!(row.error.as_deref(), Some("secret_shape"));
    world.complete(Turn::new()).await;
    assert_eq!(titler.calls(), 3);
    assert_eq!(
        world.state.title_counters.snapshot().failures["secret_shape"],
        3
    );
}

#[tokio::test]
async fn a_known_secret_value_in_the_title_is_one_final_failure() {
    // Secret store の値が出力に出たら、同じ入力ではまた出るので 1 回で最終にする。
    let titler = Titler::new([
        Reply::Text("<title>Rotate very-private-store-value</title>"),
        Reply::Text("<title>Never used</title>"),
    ]);
    let world = World::with_secrets(
        &[("titler", "no_training", titler.clone())],
        &[("db", "very-private-store-value")],
    );
    world.complete(Turn::new()).await;
    world.settle().await;
    let row = world.row().await.expect("final failure at once");
    assert_eq!(row.state, AutoTitleStatus::Failed);
    assert_eq!(row.error.as_deref(), Some("secret"));
    assert!(row.title.is_none());
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 1);
    assert_eq!(world.state.title_counters.snapshot().failures["secret"], 1);
    // 入力には伏せた値が送られている。
    assert!(!titler.input(0).contains("very-private-store-value"));
}

#[tokio::test]
async fn a_redacted_word_in_the_title_does_not_end_the_conversation() {
    let titler = Titler::new([Reply::Text("<title>[REDACTED] in axum</title>")]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(
        world.view().await,
        (Some("[REDACTED] in axum".into()), AutoTitleState::Done)
    );
}

#[tokio::test]
async fn a_literal_redacted_word_is_not_a_secret() {
    let titler = Titler::new([Reply::Text(
        "<title>Why [REDACTED] shows up in logs</title>",
    )]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(
        world.view().await,
        (
            Some("Why [REDACTED] shows up in logs".into()),
            AutoTitleState::Done
        )
    );
}

#[tokio::test]
async fn a_japanese_conversation_gets_one_language_retry() {
    let titler = Titler::new([
        Reply::Text("<title>Axum middleware</title>"),
        Reply::Text("<title>axum ミドルウェア</title>"),
    ]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world
        .complete(Turn {
            prompt: "axum のミドルウェアの書き方を教えて",
            ..Turn::new()
        })
        .await;
    world.settle().await;
    assert_eq!(titler.calls(), 2);
    assert!(titler.input(1).ends_with("Write the title in Japanese."));
    assert_eq!(world.view().await.0.as_deref(), Some("axum ミドルウェア"));
}

#[tokio::test]
async fn a_japanese_conversation_fails_with_language_when_the_retry_does_not_help() {
    let titler = Titler::new([
        Reply::Text("<title>Axum middleware</title>"),
        Reply::Text("<title>Still English</title>"),
        Reply::Text("<title>Axum</title>"),
    ]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    let turn = Turn {
        prompt: "axum のミドルウェアの書き方を教えて",
        ..Turn::new()
    };
    world.complete(turn).await;
    world.settle().await;
    assert_eq!(titler.calls(), 2);
    assert_eq!(world.state.title_jobs.failure(KEY).unwrap().count, 1);
    assert_eq!(
        world.state.title_counters.snapshot().failures["language"],
        1
    );
}

#[tokio::test]
async fn an_english_conversation_is_not_language_checked() {
    let titler = Titler::new([Reply::Text("<title>Axum middleware</title>")]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 1);
}

// ---- 送る本文 ----

#[tokio::test]
async fn attachments_and_notifications_are_not_sent() {
    let titler = Titler::new([Reply::Text("<title>Review a file</title>")]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world
        .complete(Turn {
            prompt: "<agent-notification>\n<result>NOTICE-BODY</result>\n</agent-notification>\n\n<attached_file name=\"main.rs\">\nFILE-BODY </attached_file> STILL-BODY\n</attached_file>\n\nReview this",
            ..Turn::new()
        })
        .await;
    world.settle().await;
    let sent = titler.input(0);
    assert!(sent.contains("[attached: main.rs]"), "{sent}");
    assert!(sent.contains("Review this"));
    for leaked in ["NOTICE-BODY", "FILE-BODY", "STILL-BODY"] {
        assert!(!sent.contains(leaked), "{leaked} leaked: {sent}");
    }
}

#[tokio::test]
async fn the_system_prompt_is_fixed_and_no_tools_or_resume_are_requested() {
    let titler = Titler::new([Reply::Text("<title>Title</title>")]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    world.settle().await;
    let request = titler.seen.lock().unwrap()[0].clone();
    assert_eq!(request.system_prompt.as_deref(), Some(SYSTEM_PROMPT));
    assert!(request.resume_session_id.is_none());
    assert!(request.reasoning_effort.is_none());
    assert!(request.mcps.is_empty());
}

// ---- delete ----

#[tokio::test]
async fn deleting_the_conversation_while_the_title_is_generated_leaves_nothing() {
    let titler = Titler::new([Reply::Text("<title>Late title</title>")]);
    let gate = titler.gated();
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    assert_eq!(world.view().await.1, AutoTitleState::Pending);
    // 会話の削除と同じ手順 (行を消し、メモリの印を忘れる)。
    world
        .state
        .sessions
        .delete_session_with_handoffs(KEY)
        .await
        .unwrap();
    world.state.title_jobs.forget(KEY);
    gate.notify_one();
    // ジョブが終わるのを待つ (印は無いので、呼び出しが 1 件の記録になるまで)。
    tokio::time::timeout(Duration::from_secs(10), async {
        while world.state.title_counters.snapshot().successes == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the job finishes");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(world.row().await.is_none(), "the row must not come back");
    assert_eq!(world.view().await, (None, AutoTitleState::None));
    assert!(world.state.title_jobs.failure(KEY).is_none());
}

#[tokio::test]
async fn a_failure_after_the_conversation_was_deleted_does_not_bring_back_the_slot() {
    let titler = Titler::new([Reply::Fail]);
    let gate = titler.gated();
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    world
        .state
        .sessions
        .delete_session_with_handoffs(KEY)
        .await
        .unwrap();
    world.state.title_jobs.forget(KEY);
    gate.notify_one();
    tokio::time::timeout(Duration::from_secs(10), async {
        while world.state.title_counters.snapshot().failures.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the job finishes");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(world.state.title_jobs.failure(KEY).is_none());
    assert!(!world.state.title_jobs.is_pending(KEY));
    assert!(world.row().await.is_none());
}

#[tokio::test]
async fn the_conversation_key_can_be_reused_after_a_delete() {
    let titler = Titler::new([
        Reply::Text("<title>Old</title>"),
        Reply::Text("<title>New</title>"),
    ]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    world.settle().await;
    world.complete(Turn::new()).await;
    world
        .state
        .sessions
        .delete_session_with_handoffs(KEY)
        .await
        .unwrap();
    world.state.title_jobs.forget(KEY);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 2);
    assert_eq!(world.view().await.0.as_deref(), Some("New"));
}

#[test]
fn only_one_state_value_is_ever_serialized() {
    for (state, text) in [
        (AutoTitleState::None, "\"none\""),
        (AutoTitleState::Pending, "\"pending\""),
        (AutoTitleState::Done, "\"done\""),
        (AutoTitleState::Failed, "\"failed\""),
    ] {
        assert_eq!(serde_json::to_string(&state).unwrap(), text);
    }
}

// ---- policy: 取得の失敗 ----

#[test]
fn a_failed_handoff_lookup_is_treated_as_no_training() {
    use DataPolicy::{NoTraining, TrainingAllowed, Unknown};
    // 記録が取れなければ、自分の接続が緩くても NoTraining。
    for own in [Some(TrainingAllowed), Some(Unknown), None] {
        assert_eq!(
            decide_source_policy(own, None, Err(kotoyose_storage::StorageError::Lock)),
            NoTraining
        );
    }
    // 取れて記録が無ければ、自分の接続だけで決める。
    assert_eq!(
        decide_source_policy(Some(TrainingAllowed), None, Ok(None)),
        TrainingAllowed
    );
    assert_eq!(decide_source_policy(None, None, Ok(None)), NoTraining);
}

#[test]
fn the_stricter_of_the_completed_and_the_failed_turn_decides_the_policy() {
    use DataPolicy::{NoTraining, TrainingAllowed, Unknown};
    for (own, failed, expected) in [
        (Some(TrainingAllowed), Some(NoTraining), NoTraining),
        (Some(NoTraining), Some(TrainingAllowed), NoTraining),
        (Some(Unknown), Some(TrainingAllowed), TrainingAllowed),
        (Some(TrainingAllowed), Some(Unknown), TrainingAllowed),
        (Some(Unknown), Some(Unknown), Unknown),
        (None, Some(Unknown), NoTraining),
        (Some(TrainingAllowed), None, TrainingAllowed),
    ] {
        assert_eq!(
            decide_source_policy(own, failed, Ok(None)),
            expected,
            "{own:?} {failed:?}"
        );
    }
}

// ---- 停止・失敗した最初の依頼 ----

#[test]
fn the_recorded_policy_is_the_stricter_of_both_keys() {
    use DataPolicy::{NoTraining, TrainingAllowed};
    let row = |metadata| InteractionRecord {
        metadata,
        ..Default::default()
    };
    let run = |policy| serde_json::json!({"provider": "openai", "data_policy": policy});
    for (metadata, expected) in [
        (serde_json::json!({}), None),
        (serde_json::json!({"ran_on_policy": "broken"}), None),
        (
            serde_json::json!({"ran_on_policy": "training_allowed"}),
            Some(TrainingAllowed),
        ),
        (
            serde_json::json!({"run_connection": run(TrainingAllowed), "ran_on_policy": "no_training"}),
            Some(NoTraining),
        ),
        (
            serde_json::json!({"run_connection": run(NoTraining), "ran_on_policy": "training_allowed"}),
            Some(NoTraining),
        ),
    ] {
        assert_eq!(
            recorded_policy(&row(metadata.clone())),
            expected,
            "{metadata}"
        );
    }
}

/// 失敗した最初の依頼。`recorded` は行に残った接続の policy。
fn failed_first(recorded: Option<DataPolicy>) -> Turn {
    Turn {
        failed: true,
        prompt: "ORIGINAL-REQUEST",
        response: "",
        recorded,
        ..Turn::new()
    }
}

fn follow_up(policy: DataPolicy) -> Turn {
    Turn {
        prompt: "WHY-DID-IT-STOP",
        response: "COMPLETED-REPLY",
        policy: Some(policy),
        ..Turn::new()
    }
}

#[tokio::test]
async fn the_oldest_failed_request_replaces_the_follow_up_question() {
    let titler = Titler::new([Reply::Text("<title>Original</title>")]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world
        .complete(failed_first(Some(DataPolicy::NoTraining)))
        .await;
    world
        .complete(Turn {
            prompt: "SECOND-FAILURE",
            ..failed_first(Some(DataPolicy::NoTraining))
        })
        .await;
    world.complete(follow_up(DataPolicy::NoTraining)).await;
    world.settle().await;
    let sent = titler.input(0);
    assert!(sent.contains("ORIGINAL-REQUEST"), "{sent}");
    assert!(sent.contains("COMPLETED-REPLY"), "{sent}");
    assert!(!sent.contains("WHY-DID-IT-STOP"), "{sent}");
    assert!(!sent.contains("SECOND-FAILURE"), "{sent}");
}

#[tokio::test]
async fn the_stricter_connection_of_the_two_turns_limits_the_candidates() {
    use DataPolicy::{NoTraining, TrainingAllowed};
    for (failed, completed) in [(NoTraining, TrainingAllowed), (TrainingAllowed, NoTraining)] {
        let open = Titler::new([]);
        let strict = Titler::new([Reply::Text("<title>Strict</title>")]);
        let world = World::new(&[
            ("open", "training_allowed", open.clone()),
            ("strict", "no_training", strict.clone()),
        ]);
        world.complete(failed_first(Some(failed))).await;
        world.complete(follow_up(completed)).await;
        world.settle().await;
        assert_eq!(open.calls(), 0, "{failed:?} {completed:?}");
        assert!(strict.input(0).contains("ORIGINAL-REQUEST"));
    }
    let open = Titler::new([Reply::Text("<title>Open</title>")]);
    let world = World::new(&[("open", "training_allowed", open.clone())]);
    world.complete(failed_first(Some(TrainingAllowed))).await;
    world.complete(follow_up(TrainingAllowed)).await;
    world.settle().await;
    assert!(open.input(0).contains("ORIGINAL-REQUEST"));
}

#[tokio::test]
async fn a_failed_request_without_a_recorded_policy_is_not_used() {
    let open = Titler::new([Reply::Text("<title>Open</title>")]);
    let world = World::new(&[("open", "training_allowed", open.clone())]);
    world.complete(failed_first(None)).await;
    // 2 件目に記録があっても、一番古い 1 件で決められなければ使わない。
    world
        .complete(failed_first(Some(DataPolicy::TrainingAllowed)))
        .await;
    world.complete(follow_up(DataPolicy::TrainingAllowed)).await;
    world.settle().await;
    let sent = open.input(0);
    assert!(sent.contains("WHY-DID-IT-STOP"), "{sent}");
    assert!(!sent.contains("ORIGINAL-REQUEST"), "{sent}");
}

#[tokio::test]
async fn a_retry_keeps_using_the_failed_request() {
    let titler = Titler::new([Reply::Fail, Reply::Text("<title>Recovered</title>")]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world
        .complete(failed_first(Some(DataPolicy::NoTraining)))
        .await;
    world.complete(follow_up(DataPolicy::NoTraining)).await;
    world.settle().await;
    world.complete(Turn::new()).await;
    world.settle().await;
    assert!(titler.input(1).contains("ORIGINAL-REQUEST"));
}

// ---- 出力の形式 ----

#[tokio::test]
async fn an_answer_without_tags_is_retried_and_the_tagged_title_is_stored() {
    let titler = Titler::new([
        Reply::Text("Japanese title, under 24 characters.\n\n調査の会話が途中で中断された原因"),
        Reply::Text("Japanese title, under 24 characters.\n\n<title>調査中断の原因確認</title>"),
    ]);
    let world = World::new(&[("titler", "no_training", titler.clone())]);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 2);
    assert_eq!(world.view().await.0.as_deref(), Some("調査中断の原因確認"));
}

// ---- PostgreSQL (KOTOYOSE_TEST_DATABASE_URL の使い捨て DB だけ) ----

/// `first_eligible_turn` から claim・保存までを PG で通す。URL が無ければ何もしない。
#[tokio::test]
async fn the_whole_flow_runs_on_postgres() {
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return;
    };
    let pool = StoragePool::connect(Some(&url)).await.unwrap();
    let key = format!("title-{}", uuid::Uuid::new_v4());
    let titler = Titler::new([Reply::Text("<title>Postgres title</title>")]);
    let world = World::on_pool(&[("titler", "no_training", titler.clone())], pool, &key);

    // 失敗した turn と wake の turn は数えない。最初の完了した turn で付く。
    world
        .complete(Turn {
            failed: true,
            ..Turn::new()
        })
        .await;
    world
        .complete(Turn {
            wake: true,
            ..Turn::new()
        })
        .await;
    assert_eq!(titler.calls(), 0);
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 1);
    assert_eq!(
        world.view().await,
        (Some("Postgres title".into()), AutoTitleState::Done)
    );
    // 2 つ目の turn では動かない。
    world.complete(Turn::new()).await;
    world.settle().await;
    assert_eq!(titler.calls(), 1);

    // 会話の削除で行が消え、キーを使い回しても前の行は復活しない。
    world
        .state
        .sessions
        .delete_session_with_handoffs(&key)
        .await
        .unwrap();
    world.state.title_jobs.forget(&key);
    assert!(world.row().await.is_none());
    assert_eq!(world.view().await, (None, AutoTitleState::None));
}

/// 生成中の削除と書き込みが競合しても、行が復活しない (PG の `FOR SHARE` の条件付き挿入)。
#[tokio::test]
async fn a_delete_during_generation_leaves_no_row_on_postgres() {
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return;
    };
    let pool = StoragePool::connect(Some(&url)).await.unwrap();
    let key = format!("title-{}", uuid::Uuid::new_v4());
    let titler = Titler::new([Reply::Text("<title>Late title</title>")]);
    let gate = titler.gated();
    let world = World::on_pool(&[("titler", "no_training", titler.clone())], pool, &key);
    world.complete(Turn::new()).await;
    assert_eq!(world.view().await.1, AutoTitleState::Pending);
    world
        .state
        .sessions
        .delete_session_with_handoffs(&key)
        .await
        .unwrap();
    world.state.title_jobs.forget(&key);
    gate.notify_one();
    tokio::time::timeout(Duration::from_secs(10), async {
        while world.state.title_counters.snapshot().successes == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the job finishes");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(world.row().await.is_none(), "the row must not come back");
    assert_eq!(world.view().await, (None, AutoTitleState::None));
}
