//! ターンのイベントを配信と並行して保存する。
use crate::state::AppState;
use futures_util::StreamExt;
use kotoyose_domain::{TurnEvent, turn_metrics::TurnMetrics};
use kotoyose_runtime::TurnStream;
use kotoyose_storage::{
    HOST_RESTART_CAUSE, InteractionEventRow, InteractionRecord, RESTART_REASON, SessionRecord,
    SessionRepository, StorageError, meta,
};
use serde_json::json;
use std::{
    panic::AssertUnwindSafe,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};

const FLUSH_EVENT_COUNT: usize = 25;
const FLUSH_INTERVAL: Duration = Duration::from_millis(250);
const CANCELLED: &str = "turn cancelled or incomplete";
const INCOMPLETE: &str = "runtime stream ended without completion";
/// 再開の対象になる turn が、生きている時刻を残す間隔。
const ALIVE_INTERVAL: Duration = Duration::from_secs(60);

enum Write {
    Event(InteractionEventRow),
    /// 行の metadata に、turn の途中で足す分。
    Metadata(serde_json::Value),
    Finish(Outcome),
}

enum Outcome {
    Completed {
        text: String,
        tokens: (Option<i32>, Option<i32>),
        runtime_session_id: Option<String>,
    },
    Failed(String, chrono::DateTime<chrono::Utc>),
    /// 終端が来ないまま送り手がいなくなった。
    Dropped,
}

/// turn が Host の再起動で止まった、という行の印。
fn stopped_by_restart(at: chrono::DateTime<chrono::Utc>) -> serde_json::Value {
    json!({ (meta::STOPPED): {"cause": HOST_RESTART_CAUSE, "at": at} })
}

async fn flush_pending(
    sessions: &SessionRepository,
    id: i64,
    events: &mut Vec<InteractionEventRow>,
    resolved: Option<&OnceLock<RecordedRoute>>,
    route_saved: &mut bool,
) -> Result<(), StorageError> {
    if !*route_saved && let Some(route) = resolved.and_then(OnceLock::get) {
        route.save(sessions, id).await?;
        *route_saved = true;
    }
    sessions.append_events(id, events).await
}

async fn write_events(
    sessions: &SessionRepository,
    id: i64,
    mut queue: mpsc::UnboundedReceiver<Write>,
    mut next: Option<Write>,
    resolved: Option<&OnceLock<RecordedRoute>>,
    route_saved: &mut bool,
) -> Result<Outcome, StorageError> {
    let mut events = Vec::with_capacity(FLUSH_EVENT_COUNT);
    let mut deadline = Instant::now();
    loop {
        match next {
            Some(Write::Event(event)) => {
                if events.is_empty() {
                    deadline = Instant::now() + FLUSH_INTERVAL;
                }
                events.push(event);
                if events.len() == FLUSH_EVENT_COUNT {
                    flush_pending(sessions, id, &mut events, resolved, route_saved).await?;
                }
            }
            Some(Write::Metadata(patch)) => {
                // 走った候補の記録を先に残し、再開先だけがある行を作らない。
                flush_pending(sessions, id, &mut events, resolved, route_saved).await?;
                sessions.merge_interaction_metadata(id, &patch).await?;
            }
            Some(Write::Finish(outcome)) => {
                flush_pending(sessions, id, &mut events, resolved, route_saved).await?;
                return Ok(outcome);
            }
            None => {
                flush_pending(sessions, id, &mut events, resolved, route_saved).await?;
                return Ok(Outcome::Dropped);
            }
        }

        if !events.is_empty() {
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline) => {
                    flush_pending(sessions, id, &mut events, resolved, route_saved).await?;
                }
                message = queue.recv() => {
                    next = message;
                    continue;
                }
            }
        }
        next = queue.recv().await;
    }
}

pub(super) struct RecordedRoute {
    pub reference: kotoyose_runtime::TurnReference,
    /// 保存済みセッションを再開できず、再開なしでやり直した turn。
    pub session_restarted: kotoyose_runtime::SessionReport,
    pub cache_key: String,
    pub provider: String,
    pub model: String,
    /// 実際に動いた接続の名前と `data_policy`。タイトルの自動生成が、元の会話より学習されうる
    /// 接続へ送らないために使う。接続の名前はここでは保存しない。
    pub connection: String,
    pub data_policy: kotoyose_domain::DataPolicy,
    /// 依頼が渡った接続 (落ちて切り替えた候補を含む) のうち最も厳しい `data_policy`。
    /// detached の行に `ran_on_policy` として残す。
    pub strictest_policy: kotoyose_domain::DataPolicy,
    pub target: serde_json::Value,
}

impl RecordedRoute {
    async fn save(&self, sessions: &SessionRepository, id: i64) -> Result<(), StorageError> {
        sessions
            .record_route_with_target(id, &self.provider, &self.model, Some(&self.target))
            .await?;
        // 停止・失敗で終わっても残るように、route と一緒に書く。
        sessions
            .merge_interaction_metadata(
                id,
                &json!({kotoyose_storage::meta::RAN_ON_POLICY: self.strictest_policy}),
            )
            .await?;
        Ok(())
    }

    /// 会話の次の turn が続ける CLI のセッションを残す。
    async fn keep_session(&self, state: &AppState, runtime: &str) -> Result<(), StorageError> {
        state
            .sessions
            .upsert_session(SessionRecord {
                conversation_key: self.cache_key.clone(),
                claude_session_id: runtime.into(),
                runtime_session_id: Some(runtime.into()),
                provider: self.provider.clone(),
                model: self.model.clone(),
                metadata: json!({}),
            })
            .await?;
        state
            .runtime
            .sessions
            .insert(self.cache_key.clone(), runtime.into());
        Ok(())
    }
}

/// 停止・失敗した turn のセッションも残す。残さないと、最初の turn を止めた会話の続きが、前の内容を知らない
/// 新しいセッションで始まる。
async fn keep_unfinished_session(
    state: &AppState,
    route: Option<&RecordedRoute>,
) -> Result<(), StorageError> {
    match route.and_then(|route| Some((route, route.session_restarted.announced()?))) {
        Some((route, runtime)) => route.keep_session(state, &runtime).await,
        None => Ok(()),
    }
}

/// attached は最初のイベントで保存する。detached の行は turn の開始時に確保済み。
pub(super) enum Recording {
    Attached(Box<InteractionRecord>),
    Detached { id: i64, owner: Option<String> },
}

/// `persist` が保存し終えた turn の結果。
struct Completion {
    interaction_id: i64,
    /// 応答の本文が空でない完了か (失敗・取消・空の応答は false)。
    completed: bool,
    metrics: Option<TurnMetrics>,
    /// この turn を実際に動かした接続の名前と `data_policy` (記録に無ければ None)。
    ran_on: Option<(String, kotoyose_domain::DataPolicy)>,
}

async fn persist(
    state: &AppState,
    recording: Recording,
    resolved: Arc<OnceLock<RecordedRoute>>,
    mut queue: mpsc::UnboundedReceiver<Write>,
) -> Result<Completion, StorageError> {
    let first = queue.recv().await;
    let (id, detached) = match recording {
        Recording::Attached(record) => (state.sessions.record_received(*record).await?, false),
        Recording::Detached { id, .. } => (id, true),
    };
    let result = async {
        let mut route_saved = false;
        if detached && let Some(route) = resolved.get() {
            route.save(&state.sessions, id).await?;
            route_saved = true;
        }
        let outcome = write_events(
            &state.sessions,
            id,
            queue,
            first,
            detached.then_some(resolved.as_ref()),
            &mut route_saved,
        )
        .await?;
        // 子からの進捗が候補の決定より先に届くことがある。
        let route = resolved.get();
        if detached
            && !route_saved
            && let Some(route) = route
        {
            route.save(&state.sessions, id).await?;
        }
        let mut completed = false;
        let metrics = match outcome {
            Outcome::Completed {
                text,
                tokens,
                runtime_session_id,
            } => {
                completed = !text.trim().is_empty();
                if let (Some(runtime), Some(route)) = (&runtime_session_id, route) {
                    route.keep_session(state, runtime).await?;
                }
                state
                    .sessions
                    .record_live_completion_with_reference(
                        id,
                        &text,
                        tokens.0,
                        tokens.1,
                        kotoyose_storage::RuntimeCompletion {
                            session_id: runtime_session_id.as_deref(),
                            turn_ref: route
                                .and_then(|route| route.reference.get())
                                .map(String::as_str),
                        },
                    )
                    .await?
            }
            Outcome::Failed(message, finished_at) => {
                keep_unfinished_session(state, route).await?;
                state
                    .sessions
                    .record_failed_at(id, &message, finished_at)
                    .await?
            }
            Outcome::Dropped => {
                keep_unfinished_session(state, route).await?;
                let now = chrono::Utc::now();
                let message = if detached && state.turns.is_shutting_down() {
                    state
                        .sessions
                        .merge_interaction_metadata(id, &stopped_by_restart(now))
                        .await?;
                    RESTART_REASON
                } else {
                    CANCELLED
                };
                state.sessions.record_failed_at(id, message, now).await?
            }
        };
        if route.is_some_and(|route| route.session_restarted.restarted()) {
            // 印の保存に失敗しても turn の結果は変えない。
            if let Err(error) = state
                .sessions
                .merge_interaction_metadata(id, &json!({"session_restarted": true}))
                .await
            {
                tracing::warn!(%error, "could not mark the restarted session");
            }
        }
        Ok(Completion {
            interaction_id: id,
            completed,
            metrics,
            ran_on: route.map(|route| (route.connection.clone(), route.data_policy)),
        })
    }
    .await;
    if result.is_err()
        && let Err(error) = state
            .sessions
            .record_failed(id, "turn persistence failed")
            .await
    {
        tracing::error!(%error, "could not mark interaction failed");
    }
    result
}

struct ApprovalOwners {
    state: Arc<AppState>,
    ids: Vec<String>,
}

impl Drop for ApprovalOwners {
    fn drop(&mut self) {
        let mut owners = self.state.approval_owners.lock().expect("approval owners");
        for id in &self.ids {
            owners.remove(id);
        }
    }
}

/// CLI が新しいセッション ID を知らせるまで待つ。
async fn announced_session(
    session: &mut Option<tokio::sync::watch::Receiver<Option<String>>>,
) -> Option<String> {
    let Some(session) = session else {
        return std::future::pending().await;
    };
    loop {
        if session.changed().await.is_err() {
            return std::future::pending().await;
        }
        if let Some(id) = session.borrow_and_update().clone() {
            return Some(id);
        }
    }
}

pub(super) fn record_stream(
    state: Arc<AppState>,
    stream: TurnStream,
    recording: Recording,
    resolved: Arc<OnceLock<RecordedRoute>>,
    live: Option<Arc<crate::turns::LiveTurn>>,
) -> TurnStream {
    let owner = match &recording {
        Recording::Attached(record) => record.api_key_name.clone(),
        Recording::Detached { owner, .. } => owner.clone(),
    };
    // 委譲の進捗など、実行系の外から注入されたイベント。同じ seq で保存して流す。
    // ストリームが最初に poll される前の注入も取りこぼさないよう、ここで結び付ける。
    let (inject, mut injected) = mpsc::unbounded_channel();
    if let Some(turn) = &live {
        turn.set_recorder(inject);
    }
    let (send, queue) = mpsc::unbounded_channel();
    let writer_state = state.clone();
    let writer_live = live.clone();
    // 受信側が順序と最終状態を管理する。body の破棄時は送信側が閉じ、残りを保存する。
    let mut writer = tokio::spawn(async move {
        match persist(&writer_state, recording, resolved, queue).await {
            Ok(done) => {
                if let Some(turn) = &writer_live {
                    if let Some(metrics) = done.metrics {
                        let _ = turn.metrics.set(metrics);
                    }
                    // 終端イベントは writer の完了を待って流れる。ここでは条件の確認と claim だけを済ませ、
                    // モデルの呼び出しは切り離される。
                    if done.completed {
                        crate::title::start_if_first(
                            &writer_state,
                            turn.clone(),
                            done.interaction_id,
                            done.ran_on,
                        )
                        .await;
                    }
                }
                Ok(())
            }
            Err(error) => {
                tracing::error!(%error, "turn persistence failed");
                Err(error)
            }
        }
    });
    Box::pin(async_stream::stream! {
        let mut approvals = ApprovalOwners { state, ids: Vec::new() };
        let mut seq = 0..;
        let mut text = String::new();
        let mut tokens = (None, None);
        let mut stream = AssertUnwindSafe(stream).catch_unwind();
        // 再開の対象になる turn だけが、CLI のセッションと生きている時刻を途中で残す。
        let mut session = live
            .as_ref()
            .filter(|turn| turn.meta.turn_settings.is_some())
            .map(|turn| turn.session_sink().subscribe());
        let mut alive = tokio::time::interval(ALIVE_INTERVAL);
        loop {
            let resumable = session.is_some();
            let event = tokio::select! {
                biased;
                Some(event) = injected.recv() => event,
                Some(id) = announced_session(&mut session) => {
                    let _ = send.send(Write::Metadata(json!({ (meta::RESUME_SESSION): id })));
                    continue;
                }
                _ = alive.tick(), if resumable => {
                    let _ = send.send(Write::Metadata(json!({ (meta::ALIVE_AT): chrono::Utc::now() })));
                    continue;
                }
                next = stream.next() => match next {
                    Some(next) => next.unwrap_or_else(|_| {
                        tracing::error!("turn execution panicked");
                        crate::turns::internal_error()
                    }),
                    None => break,
                },
            };
            if let TurnEvent::PermissionRequest { request_id, .. } = &event
                && let Some(owner) = &owner
            {
                approvals.state.approval_owners.lock().expect("approval owners")
                    .insert(request_id.clone(), owner.clone());
                approvals.ids.push(request_id.clone());
            }
            let payload = serde_json::to_value(&event).expect("turn event");
            let row = InteractionEventRow {
                id: 0,
                interaction_id: 0,
                seq: seq.next().expect("event sequence"),
                ts: chrono::Utc::now(),
                kind: payload["type"].as_str().expect("turn event type").into(),
                tool_name: payload["name"].as_str().map(str::to_owned),
                summary: None,
                payload: Some(payload),
            };
            if send.send(Write::Event(row)).is_err() {
                break;
            }
            let outcome = match &event {
                TurnEvent::TextDelta { text: delta, .. } => {
                    text.push_str(delta);
                    None
                }
                TurnEvent::Usage { prompt_tokens, completion_tokens, .. } => {
                    tokens = (i32::try_from(*prompt_tokens).ok(), i32::try_from(*completion_tokens).ok());
                    None
                }
                TurnEvent::Done { runtime_session_id, .. } => Some(Outcome::Completed {
                    text: std::mem::take(&mut text),
                    tokens,
                    runtime_session_id: runtime_session_id.clone(),
                }),
                TurnEvent::Error { code, message, .. } => {
                    let stopped_at = live.as_ref().and_then(|turn| turn.stopped_at.get().copied());
                    let finished_at = match code.as_str() {
                        crate::turns::CANCELLED_CODE => stopped_at.unwrap_or_else(chrono::Utc::now),
                        _ => chrono::Utc::now(),
                    };
                    let restart = live.as_ref().is_some_and(|turn| turn.note_failure());
                    if restart {
                        let _ = send.send(Write::Metadata(stopped_by_restart(finished_at)));
                    }
                    // 更新の割り込みは「取消」のまま残し、CLI が先に落ちた失敗は再起動によるものと書く。
                    let message = if restart && code != crate::turns::CANCELLED_CODE {
                        RESTART_REASON.into()
                    } else {
                        message.clone()
                    };
                    Some(Outcome::Failed(message, finished_at))
                }

                _ => None,
            };
            if let Some(outcome) = outcome {
                if send.send(Write::Finish(outcome)).is_ok() && matches!((&mut writer).await, Ok(Ok(()))) {
                    yield event;
                    return;
                }
                break;
            }
            yield event;
        }
        // ここでキューが閉じている場合、切断ではなく保存側で失敗している。
        if !send.is_closed()
            && send.send(Write::Finish(Outcome::Failed(INCOMPLETE.into(), chrono::Utc::now()))).is_ok()
            && matches!(writer.await, Ok(Ok(())))
        {
            yield TurnEvent::Error {code:"incomplete_stream".into(),message:INCOMPLETE.into(),retryable:false};
        } else {
            yield TurnEvent::Error {code:"storage_error".into(),message:"turn persistence failed".into(),retryable:false};
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::Stream;
    use kotoyose_storage::StoragePool;

    #[tokio::test]
    async fn incomplete_stream_persists_a_failure_before_reporting_it() {
        let state = AppState::new(
            Default::default(),
            None,
            StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", None),
            None,
        );
        let id = state
            .sessions
            .record_received(InteractionRecord::default())
            .await
            .unwrap();
        let mut stream = record_stream(
            state.clone(),
            Box::pin(futures_util::stream::empty()),
            Recording::Detached { id, owner: None },
            Arc::default(),
            None,
        );
        assert!(
            matches!(stream.next().await, Some(TurnEvent::Error { code, .. }) if code == "incomplete_stream")
        );
        let row = state.sessions.find_by_id(id).await.unwrap().unwrap();
        assert_eq!(row.status, "failed");
        assert_eq!(row.error_message.as_deref(), Some(INCOMPLETE));
    }

    #[tokio::test]
    async fn route_resolved_after_injected_progress_is_stored_before_completion() {
        let state = AppState::new(
            Default::default(),
            None,
            StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", None),
            None,
        );
        let id = state
            .sessions
            .record_received(InteractionRecord::default())
            .await
            .unwrap();
        let resolved = Arc::new(OnceLock::new());
        let (send, queue) = mpsc::unbounded_channel();
        let mut writer = Box::pin(persist(
            &state,
            Recording::Detached { id, owner: None },
            resolved.clone(),
            queue,
        ));
        send.send(Write::Event(InteractionEventRow {
            id: 0,
            interaction_id: id,
            seq: 0,
            ts: chrono::Utc::now(),
            kind: "subagent_progress".into(),
            tool_name: None,
            summary: None,
            payload: None,
        }))
        .unwrap();
        assert!(futures_util::poll!(&mut writer).is_pending());
        assert!(
            resolved
                .set(RecordedRoute {
                    reference: Default::default(),
                    session_restarted: Default::default(),
                    cache_key: "parent".into(),
                    provider: "codex".into(),
                    model: "chosen".into(),
                    connection: "codex".into(),
                    data_policy: Default::default(),
                    strictest_policy: Default::default(),
                    target: json!({"driver": "codex"}),
                })
                .is_ok()
        );
        for seq in 1..FLUSH_EVENT_COUNT as i32 {
            send.send(Write::Event(InteractionEventRow {
                id: 0,
                interaction_id: id,
                seq,
                ts: chrono::Utc::now(),
                kind: "text_delta".into(),
                tool_name: None,
                summary: None,
                payload: None,
            }))
            .unwrap();
        }
        assert!(futures_util::poll!(&mut writer).is_pending());
        // 途中まで進めた書き込みは、メモリ版の 1 本だけの接続を持っている。止めたままでは読めない。
        let mid_turn = tokio::select! {
            _ = &mut writer => panic!("the turn is not finished yet"),
            row = state.sessions.find_by_id(id) => row.unwrap().unwrap(),
        };
        assert_eq!(mid_turn.model, "chosen");
        assert_eq!(mid_turn.metadata["rewind_target"]["driver"], "codex");

        send.send(Write::Finish(Outcome::Completed {
            text: "ok".into(),
            tokens: (None, None),
            runtime_session_id: Some("runtime".into()),
        }))
        .unwrap();
        writer.await.unwrap();
        let row = state.sessions.find_by_id(id).await.unwrap().unwrap();
        assert_eq!(row.model, "chosen");
        assert_eq!(row.metadata["rewind_target"]["driver"], "codex");
        assert_eq!(row.runtime_session_id.as_deref(), Some("runtime"));
        assert_eq!(
            state.sessions.list_events(id).await.unwrap().len(),
            FLUSH_EVENT_COUNT
        );
    }

    /// タイトル用の接続に差す偽の driver。呼ばれた回数だけを数える。
    #[derive(Default)]
    struct CountingTitler(std::sync::atomic::AtomicUsize);

    #[async_trait::async_trait]
    impl kotoyose_runtime::AgentDriver for CountingTitler {
        async fn run_turn(
            &self,
            _req: kotoyose_runtime::TurnRequest,
        ) -> Result<TurnStream, kotoyose_runtime::RuntimeError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Box::pin(futures_util::stream::iter([
                TurnEvent::TextDelta {
                    text: "Title".into(),
                    block: None,
                },
                TurnEvent::Done {
                    runtime_session_id: None,
                    finish_reason: "stop".into(),
                },
            ])))
        }
    }

    #[tokio::test]
    async fn a_v1_attached_turn_never_starts_a_title() {
        // admin 所有の完了した最初の turn でも、`live` が無い (attached) 経路では動かない。
        let config = kotoyose_domain::ConfigV2::from_yaml_str(
            "version: 2\nconnections:\n  titler: {driver: openai, on: local, data_policy: no_training, auth: {kind: local_llm, base_url: 'http://localhost:9'}}\nsettings:\n  title_generation:\n    candidates:\n      - {connection: titler, model: m}\n",
        )
        .unwrap();
        let titler = Arc::new(CountingTitler::default());
        let state = AppState::with_drivers(
            config,
            None,
            StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", None),
            None,
            std::collections::HashMap::from([(
                "titler".to_owned(),
                titler.clone() as Arc<dyn kotoyose_runtime::AgentDriver>,
            )]),
        );
        let record = InteractionRecord {
            conversation_key: Some("attached".into()),
            api_key_name: Some("admin".into()),
            prompt: "hello".into(),
            ..Default::default()
        };
        let stream: TurnStream = Box::pin(futures_util::stream::iter([
            TurnEvent::TextDelta {
                text: "hi".into(),
                block: None,
            },
            TurnEvent::Done {
                runtime_session_id: None,
                finish_reason: "stop".into(),
            },
        ]));
        let mut recorded = record_stream(
            state.clone(),
            stream,
            Recording::Attached(Box::new(record)),
            Arc::default(),
            None,
        );
        while recorded.next().await.is_some() {}
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(titler.0.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!state.title_jobs.is_pending("attached"));
        assert!(
            state
                .sessions
                .get_auto_title("attached")
                .await
                .unwrap()
                .is_none()
        );
        // 前提: この turn は保存され、完了している (対象外になった理由が失敗ではない)。
        let row = state
            .sessions
            .first_eligible_turn("attached", "admin")
            .await
            .unwrap();
        assert!(row.is_some());
    }

    #[tokio::test]
    async fn closed_queue_flushes_events_before_cancellation() {
        let sessions = SessionRepository::new(StoragePool::memory());
        let id = sessions
            .record_received(InteractionRecord::default())
            .await
            .unwrap();
        let (send, mut queue) = mpsc::unbounded_channel();
        for seq in 0..2 {
            send.send(Write::Event(InteractionEventRow {
                id: 0,
                interaction_id: 0,
                seq,
                ts: chrono::Utc::now(),
                kind: "text_delta".into(),
                tool_name: None,
                summary: None,
                payload: None,
            }))
            .unwrap();
        }
        drop(send);
        let first = queue.recv().await;
        let mut route_saved = false;
        let outcome = write_events(&sessions, id, queue, first, None, &mut route_saved)
            .await
            .unwrap();
        assert!(matches!(outcome, Outcome::Dropped));
        let rows = sessions.list_events(id).await.unwrap();
        assert_eq!(rows.iter().map(|row| row.seq).collect::<Vec<_>>(), [0, 1]);
        assert!(rows.iter().all(|row| row.interaction_id == id));
    }

    async fn next(live: &mut (impl Stream<Item = (i64, TurnEvent)> + Unpin)) -> TurnEvent {
        tokio::time::timeout(Duration::from_secs(10), live.next())
            .await
            .expect("an event arrives")
            .expect("the turn is still open")
            .1
    }

    fn progress(id: &str, status: &str) -> TurnEvent {
        TurnEvent::SubagentProgress {
            mode: None,
            id: id.into(),
            alias: "helper".into(),
            status: status.into(),
            summary: None,
            conversation_key: Some("child-key".into()),
            compose: None,
        }
    }

    /// `owner` は承認の所有者の記録 (`api_key_name`) になる。
    async fn recorded_parent(
        state: &Arc<AppState>,
        owner: Option<&str>,
    ) -> (
        i64,
        Arc<crate::turns::LiveTurn>,
        mpsc::UnboundedSender<TurnEvent>,
    ) {
        let record = InteractionRecord {
            api_key_name: owner.map(str::to_owned),
            ..Default::default()
        };
        let id = state.sessions.record_received(record).await.unwrap();
        let recording = Recording::Detached {
            id,
            owner: owner.map(str::to_owned),
        };
        let (feed, source) = mpsc::unbounded_channel::<TurnEvent>();
        let lease = state.turns.reserve("admin", "parent").unwrap();
        let meta = crate::turns::TurnMeta {
            owner: "admin".into(),
            conversation_key: "parent".into(),
            interaction_id: id,
            model: "m".into(),
            request_id: "r".into(),
            context_breakdown: None,
            requested_pool: None,
            origin_child: false,
            turn_settings: None,
            turn_origin: None,
            wake_notices: None,
            queued: None,
            attached_files: None,
        };
        let turn = state.turns.start_reserved(meta, lease, {
            let state = state.clone();
            move |_, live| {
                let stream = Box::pin(async_stream::stream! {
                    let mut source = source;
                    while let Some(event) = source.recv().await {
                        yield event;
                    }
                });
                record_stream(state, stream, recording, Arc::default(), Some(live))
            }
        });
        // build は生成した task で走るので、記録側の結び付けを待つ。
        tokio::time::timeout(Duration::from_secs(10), async {
            while !turn.is_recording() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the recorder is bound");
        (id, turn, feed)
    }

    #[tokio::test]
    async fn injected_progress_is_stored_in_order_with_the_parents_own_events() {
        let state = AppState::new(
            Default::default(),
            None,
            StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", None),
            None,
        );
        let (id, turn, feed) = recorded_parent(&state, None).await;
        let mut live = Box::pin(turn.subscribe(-1));
        feed.send(TurnEvent::TextDelta {
            text: "a".into(),
            block: None,
        })
        .unwrap();
        // 記録側が流すまで待つ。注入は親の自前のイベントの後ろに並ぶ。
        assert!(matches!(next(&mut live).await, TurnEvent::TextDelta { .. }));
        assert!(turn.inject(progress("delegate:child-key", "in_progress")));
        assert!(matches!(
            next(&mut live).await,
            TurnEvent::SubagentProgress { .. }
        ));
        assert!(turn.inject(progress("delegate:child-key", "completed")));
        assert!(matches!(
            next(&mut live).await,
            TurnEvent::SubagentProgress { .. }
        ));
        feed.send(TurnEvent::Done {
            runtime_session_id: None,
            finish_reason: "stop".into(),
        })
        .unwrap();
        turn.wait_end().await;
        let rows = state.sessions.list_events(id).await.unwrap();
        let kinds: Vec<_> = rows.iter().map(|row| row.kind.as_str()).collect();
        assert_eq!(
            kinds,
            [
                "text_delta",
                "subagent_progress",
                "subagent_progress",
                "done"
            ]
        );
        assert_eq!(
            rows.iter().map(|row| row.seq).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        let payload = rows[2].payload.as_ref().unwrap();
        assert_eq!(payload["status"], "completed");
        assert_eq!(payload["conversation_key"], "child-key");
    }

    #[tokio::test]
    async fn mirrored_permission_requests_are_not_stored_for_the_parent() {
        let state = AppState::new(
            Default::default(),
            None,
            StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", None),
            None,
        );
        let (id, turn, feed) = recorded_parent(&state, Some("key")).await;
        let mut live = Box::pin(turn.subscribe(-1));
        assert!(turn.inject(TurnEvent::PermissionRequest {
            request_id: "child-request".into(),
            tool_call_id: "t".into(),
            title: "helper: Run".into(),
            tool_kind: "execute".into(),
            questions: None,
            command: None,
            review: Vec::new(),
            once: false,
        }));
        assert!(turn.inject(progress("delegate:child-key", "in_progress")));
        // 両方が流れ終わるまで待つ (承認要求は直接、進捗は記録側を通る)。
        let mut seen = [next(&mut live).await, next(&mut live).await];
        seen.sort_by_key(|event| matches!(event, TurnEvent::SubagentProgress { .. }));
        assert!(matches!(seen[0], TurnEvent::PermissionRequest { .. }));
        assert!(matches!(seen[1], TurnEvent::SubagentProgress { .. }));
        // 所有者の付いた記録でも、混ぜた承認要求は承認の所有者に登録されない (記録側を通っていない)。
        assert!(state.approval_owners.lock().unwrap().is_empty());
        feed.send(TurnEvent::Done {
            runtime_session_id: None,
            finish_reason: "stop".into(),
        })
        .unwrap();
        turn.wait_end().await;
        let rows = state.sessions.list_events(id).await.unwrap();
        assert!(rows.iter().all(|row| row.kind != "permission_request"));
        assert_eq!(
            rows.iter()
                .filter(|row| row.kind == "subagent_progress")
                .count(),
            1
        );
    }
}
