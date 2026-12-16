use super::{
    chat_candidates::{Selection, preflight, preflight_deadline},
    chat_context::{ExecutionContext, extract_prompt_text, fallback_conversation},
    chat_guard::guarded_cancellable_stream,
    chat_headers::{Delivery, EventFrames},
    chat_prepare::{CandidateRef, PreparedCandidate, policy_for_place, prepare_candidate},
    chat_selection::Composition,
    chat_start::start_candidate,
    chat_turn::{StartFailure, TurnOrigin},
    chat_window::fill_context_window,
    rewind::Strategy,
    transcript::{RecordedRoute, record_stream},
    turns::{Admission, Launched, Selected},
};
use crate::{
    delegation::{Grant, prepend_notices, render_notices},
    error::AppError,
    state::AppState,
};
use axum::{http::StatusCode, response::Response};
use futures_util::StreamExt;
use kotoyose_domain::{
    ClientPolicy, TurnEvent, alias_model_ref, policy::authorize_alias, resolve::context_window_for,
};
use kotoyose_runtime::{RuntimeError, TurnStream};
use kotoyose_storage::{InteractionRecord, SessionDetail};
use serde_json::json;
use std::sync::Arc;

struct Candidates {
    /// 候補の alias 名と、combo の候補が指定したキー名。
    names: std::vec::IntoIter<(String, Option<String>)>,
    /// 直前に選んだ alias の、まだ試していないキー。使い切るか、キー以外の失敗で捨てる。
    keys: std::collections::VecDeque<Candidate>,
    selection: Selection,
    /// 動かせず、または cooldown で外した候補とその理由。候補が尽きたときの 503 に並べる。
    skipped: Vec<String>,
    /// client の turn。503 に候補の手掛かりを載せない。
    for_client: bool,
    fixed_conversation: Option<String>,
    admitted_interaction: Option<i64>,
    /// デタッチ実行時のキャンセル通知。ガードが保留テキストを流してから終了するために渡す。
    cancel: Option<tokio::sync::watch::Receiver<bool>>,
}

struct Candidate {
    name: String,
    /// `keys` を持つ接続のとき、使うキーの名前。1 本の接続は `None` (今までどおり)。
    key: Option<String>,
    /// 理由に書くモデル参照 (`provider/model`)。
    label: String,
    /// この候補より後に試せるキーが同じ alias に残っているか。
    more_keys: bool,
    /// combo の候補と、`keys` を持つ接続が持つ。モデル別の cooldown の鍵。
    cooldown_key: Option<String>,
    /// 残高切れでキー全体を外す鍵。`cooldown_key` と同じときに持つ。
    credits_key: Option<String>,
    policy: Option<ClientPolicy>,
}

/// キーの上限による失敗。次のキーでやり直せる。
#[derive(Clone, Copy)]
enum Limit {
    /// モデル別の上限 (429)。
    Rate(Option<u64>),
    /// 残高切れ (402)。キー全体。
    Credits(Option<u64>),
}

impl Limit {
    fn of_error(error: &RuntimeError) -> Option<Self> {
        match error {
            RuntimeError::RateLimited {
                retry_after_secs, ..
            } => Some(Self::Rate(*retry_after_secs)),
            RuntimeError::CreditsExhausted { retry_after_secs } => {
                Some(Self::Credits(*retry_after_secs))
            }
            _ => None,
        }
    }

    /// 最初のイベントの Error は retry_after を持たない。
    fn of_code(code: &str) -> Option<Self> {
        match code {
            "rate_limited" => Some(Self::Rate(None)),
            "credits_exhausted" => Some(Self::Credits(None)),
            _ => None,
        }
    }
}

/// 残高切れのキーを休ませる既定の秒数。
const DEFAULT_CREDITS_REST_SECONDS: u64 = 3600;

struct CandidateSession {
    conversation: String,
    cache_key: String,
    existing: Option<SessionDetail>,
}

impl CandidateSession {
    fn event(&self) -> &'static str {
        if self.existing.is_some() {
            "resumed"
        } else {
            "created"
        }
    }
}

struct CandidateFailure {
    http: AppError,
    event: Option<Box<TurnEvent>>,
}

impl From<AppError> for CandidateFailure {
    fn from(http: AppError) -> Self {
        Self { http, event: None }
    }
}

fn check_effort(execution: &ExecutionContext) -> Result<(), AppError> {
    if execution.policy.is_none()
        && super::chat_settings::invalid_effort(execution.body.reasoning_effort.as_deref())
    {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid reasoning_effort",
        ));
    }
    Ok(())
}

impl Candidates {
    fn new(execution: &mut ExecutionContext) -> Self {
        let names = std::mem::take(&mut execution.names);
        // combo の候補は指定されたキーを持つ。alias は 1 件で、キーは接続の `keys` の順に使う。
        let names: Vec<_> = match &execution.combo {
            Some(run) => run
                .members
                .iter()
                .map(|entry| (entry.name.clone(), entry.key.clone()))
                .collect(),
            None => names.into_iter().map(|name| (name, None)).collect(),
        };
        Self {
            names: names.into_iter(),
            keys: Default::default(),
            selection: Selection::for_model(&execution.config, &execution.body.model),
            skipped: execution
                .combo
                .as_ref()
                .map(|run| run.skipped.clone())
                .unwrap_or_default(),
            for_client: execution.policy.is_some(),
            fixed_conversation: None,
            admitted_interaction: None,
            cancel: None,
        }
    }
}

/// 接続から切り離して実行する turn を開始する。`start_turn` と HTTP の detached が共有する。
pub(super) async fn start_detached(
    mut execution: ExecutionContext,
    lease: Option<crate::turns::ConversationLease>,
) -> Result<Launched, StartFailure> {
    let _work = match execution.origin {
        super::chat_turn::TurnOrigin::Delegated(_)
        | super::chat_turn::TurnOrigin::DelegatedWorktree { .. } => None,
        _ => Some(
            execution
                .state
                .work
                .enter()
                .map_err(crate::work_gauge::Draining::http)?,
        ),
    };
    check_effort(&execution)?;
    let candidates = Candidates::new(&mut execution);
    admit(execution, candidates, lease).await
}

pub(super) async fn run(
    mut execution: ExecutionContext,
    work: crate::work_gauge::WorkGuard,
) -> Result<Response, AppError> {
    check_effort(&execution)?;
    let events = EventFrames::from_headers(&execution.headers);
    let mut candidates = Candidates::new(&mut execution);
    match execution.delivery {
        Delivery::Attached => {
            let result = candidates.select(&execution, None).await;
            if result.is_err() {
                execution.handoff_attempt.cleanup().await;
            }
            let Selected {
                record,
                cache_key,
                session_event,
                stream,
                reference,
                session_restarted,
            } = result.map_err(|failure| failure.http)?;
            if let Err(error) = super::chat_settings::save_console_settings(
                &execution.state,
                execution.policy.as_ref(),
                &execution.config,
                &record,
                &execution.body,
                &execution.composition,
            )
            .await
            {
                tracing::warn!(?error, "could not save attached chat settings");
            }
            let id = record.request_id.clone();
            let model = record.model.clone();
            let route = RecordedRoute {
                reference,
                session_restarted,
                cache_key,
                provider: record.provider.clone(),
                model: record.model.clone(),
                target: record.metadata.get("rewind_target").cloned(),
            };
            let stream = record_stream(
                execution.state,
                stream,
                record,
                String::new(),
                Some(Arc::new(std::sync::OnceLock::from(route))),
                None,
            );
            let stream = Box::pin(async_stream::stream! {
                let _work = work;
                let mut stream = stream;
                while let Some(event) = stream.next().await {
                    yield event;
                }
            });
            let mut response =
                super::chat_response::attached(&execution.body, &id, &model, events, stream)
                    .await?;
            response
                .headers_mut()
                .insert("x-session-event", session_event.parse().unwrap());
            response.headers_mut().insert(
                "x-resolved-model",
                model.parse().map_err(|_| {
                    AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "invalid model name")
                })?,
            );
            Ok(response)
        }
        Delivery::Detached => match admit(execution, candidates, None).await {
            Ok(launched) => Ok(launched.into_response(events)),
            Err(StartFailure::Busy) => Ok(super::turns::busy()),
            Err(StartFailure::NothingToDeliver) => unreachable!("HTTP chat starts direct turns"),
            Err(StartFailure::Http(error)) => Err(error),
        },
    }
}

/// 管理者の親の送信が起動前に失敗したら、予約の解放後に起床対象を確かめ直す。
/// 予約の保持中に終わった子の起床は `Busy` で見送られているため。
async fn admit(
    execution: ExecutionContext,
    candidates: Candidates,
    lease: Option<crate::turns::ConversationLease>,
) -> Result<Launched, StartFailure> {
    let recheck = (execution.owner == crate::ADMIN_OWNER
        && !execution.origin.is_child()
        && !matches!(execution.origin, TurnOrigin::Wake { .. }))
    .then(|| (execution.state.clone(), execution.conversation()));
    let result = admit_reserving(execution, candidates, lease).await;
    if let (Err(failure), Some((state, key))) = (&result, recheck)
        && !matches!(failure, StartFailure::Busy)
    {
        state.delegation.try_wake(&state, crate::ADMIN_OWNER, &key);
    }
    result
}

async fn admit_reserving(
    mut execution: ExecutionContext,
    mut candidates: Candidates,
    lease: Option<crate::turns::ConversationLease>,
) -> Result<Launched, StartFailure> {
    let first = candidates.next(&execution).await?;
    // 先頭の候補が cooldown で外れても、会話キーは設定上の先頭候補のものに保つ。
    let conversation = execution.conversation();
    let lease = match lease {
        Some(lease) => lease,
        None => execution
            .state
            .turns
            .reserve(&execution.owner, &conversation)
            .map_err(|_| StartFailure::Busy)?,
    };
    let state = execution.state.clone();
    let is_parent = execution.owner == crate::ADMIN_OWNER && !execution.origin.is_child();
    let is_wake = matches!(execution.origin, TurnOrigin::Wake { .. });
    // 起動失敗時は通知を復元してから会話の予約を解放する。
    let settlement_lease = is_parent.then(|| lease.clone());
    let taken = is_parent.then(|| {
        if is_wake {
            state
                .delegation
                .take_wake_notices(&execution.owner, &conversation)
        } else {
            state
                .delegation
                .take_notices(&execution.owner, &conversation)
        }
    });
    let notices = taken.as_ref().map_or(&[][..], |taken| taken.notices());
    if is_wake && notices.is_empty() {
        return Err(StartFailure::NothingToDeliver);
    }
    prepend_notices(&mut execution.body.messages, &render_notices(notices));
    let session = execution.session(&conversation, first.as_ref()).await?;
    let session_event = session.event();
    let pending = if let Some(candidate) = first {
        let prepared = candidate
            .prepare(&execution, &session, Strategy::PreferNative)
            .await;
        if let Err(error) = &prepared
            && error.status.is_client_error()
        {
            return Err(AppError::new(error.status, &error.detail).into());
        }
        Some(Pending {
            candidate,
            session,
            prepared,
        })
    } else {
        None
    };
    // pool の実行候補はまだ未確定なので、開始フレームには候補固有の見積もりを載せない。
    let context = if candidates.selection == Selection::Alias {
        pending
            .as_ref()
            .and_then(|pending| pending.prepared.as_ref().ok())
            .map(|prepared| prepared.context.clone())
    } else {
        None
    };
    let alias = (candidates.selection == Selection::Alias).then(|| execution.body.model.clone());
    let mut record = execution.record(
        &execution.body.model,
        alias.as_deref(),
        conversation.clone(),
        session_event,
    );
    if !notices.is_empty() {
        record.metadata[kotoyose_storage::meta::NOTICES] = json!(notices.iter().map(|notice| {
            json!({"task_id": notice.task_id, "agent": notice.label, "status": notice.status})
        }).collect::<Vec<_>>());
    }
    if !is_wake {
        super::chat_settings::save_console_settings(
            &state,
            execution.policy.as_ref(),
            &execution.config,
            &record,
            &execution.body,
            &execution.composition,
        )
        .await?;
    }
    candidates.fixed_conversation = Some(conversation.clone());
    let owner = execution.owner.clone();
    let parent_settings = is_parent.then(|| execution.turn_settings());
    let chain = match execution.origin {
        TurnOrigin::Wake { chain } => chain,
        _ => 0,
    };
    let admission = Admission {
        record,
        context,
        lease,
        session_event,
        resolved_alias: alias,
        origin_child: execution.origin.is_child(),
        grants: execution.grants.clone(),
    };
    let previous_parent = parent_settings.map(|settings| {
        state
            .delegation
            .parent_started(&owner, &conversation, settings, chain)
    });
    let launched = super::turns::launch(
        state.clone(),
        admission,
        move |interaction_id, cancel| async move {
            candidates.admitted_interaction = Some(interaction_id);
            candidates.cancel = Some(cancel);
            let result = candidates.select(&execution, pending).await;
            if result.is_err() {
                execution.handoff_attempt.cleanup().await;
            }
            result.map_err(|failure| {
                failure
                    .event
                    .map(|event| *event)
                    .unwrap_or_else(|| super::turns::preflight_error(failure.http))
            })
        },
    )
    .await;
    let launched = match launched {
        Ok(launched) => launched,
        Err(error) => {
            if let Some(previous) = previous_parent {
                state
                    .delegation
                    .restore_parent(&owner, &conversation, previous);
            }
            drop(taken);
            return Err(error.into());
        }
    };
    if let Some(taken) = taken {
        if !is_wake {
            state.delegation.clear_hold(&owner, &conversation);
        }
        let turn = launched.turn.clone();
        state
            .delegation
            .project_approvals(&owner, &conversation, &turn, &state.approvals);
        let taken = taken.commit();
        // 通知が無ければ、終了イベントの公開時に通常どおり予約を解放する。
        let settlement_lease = settlement_lease.filter(|_| !taken.is_empty());
        let state = state.clone();
        tokio::spawn(async move {
            state
                .delegation
                .settle(&state, &owner, &conversation, turn, taken, settlement_lease)
                .await;
        });
    }
    Ok(launched)
}

struct Pending {
    candidate: Candidate,
    session: CandidateSession,
    prepared: Result<PreparedCandidate, AppError>,
}

impl Candidates {
    async fn next(&mut self, execution: &ExecutionContext) -> Result<Option<Candidate>, AppError> {
        loop {
            if let Some(candidate) = self.keys.pop_front() {
                // 取り出す時点でも確かめる。待っている間に別の turn が休ませたキーを使わない。
                if let Some(until) = self
                    .resting_until(execution, &candidate.cooldown_key, &candidate.credits_key)
                    .await
                {
                    self.skipped.push(candidate.resting_reason(until));
                    continue;
                }
                return Ok(Some(candidate));
            }
            let Some((name, pinned)) = self.names.next() else {
                return Ok(None);
            };
            let target = execution
                .combo
                .as_ref()
                .and_then(|run| run.targets.get(&name));
            // combo の候補は一時 alias だが、client の認可は combo を指す alias 自身で行う。
            let policy = execution
                .policy
                .as_ref()
                .map(|policy| policy_for_place(policy, &execution.config.aliases[&name].place));
            if let Some(policy) = &policy {
                let authorized = target.map_or(name.as_str(), |_| execution.body.model.as_str());
                authorize_alias(policy, authorized, &execution.config)?;
            }
            let alias = &execution.config.aliases[&name];
            let connection = &execution.config.connections[&alias.connection];
            // `keys` を持つ接続は、指定されたキーの 1 本、なければ書かれた順の全部。1 本の接続は `None` の 1 件。
            let keys: Vec<Option<String>> = if connection.auth.has_key_list() {
                match pinned {
                    Some(key) => vec![Some(key)],
                    None => connection
                        .auth
                        .key_entries()
                        .into_iter()
                        .map(|entry| Some(entry.name))
                        .collect(),
                }
            } else {
                vec![None]
            };
            let (connection_name, model_ref) = match target {
                Some(target) => (target.connection.clone(), target.canonical_ref.clone()),
                None => (
                    alias.connection.clone(),
                    super::chat_combo::canonical_ref(
                        &kotoyose_domain::alias_model_ref(&execution.config, alias)
                            .unwrap_or_else(|| alias.model.clone()),
                    ),
                ),
            };
            let label = target.map_or_else(
                || {
                    kotoyose_domain::alias_model_ref(&execution.config, alias)
                        .unwrap_or_else(|| alias.model.clone())
                },
                |target| target.model_ref.clone(),
            );
            let mut ready = Vec::new();
            for key in keys {
                // combo の候補と複数キーの接続だけが cooldown の鍵を持つ。1 本の alias は今までどおり持たない。
                let tracked = target.is_some() || key.is_some();
                let cooldown_key = tracked.then(|| {
                    kotoyose_domain::resolve::key_cooldown_key(
                        &model_ref,
                        &connection_name,
                        key.as_deref(),
                    )
                });
                let credits_key = tracked.then(|| {
                    kotoyose_domain::resolve::key_wide_cooldown_key(
                        &connection_name,
                        key.as_deref(),
                    )
                });
                let candidate = Candidate {
                    name: name.clone(),
                    key,
                    label: label.clone(),
                    more_keys: false,
                    cooldown_key,
                    credits_key,
                    policy: policy.clone(),
                };
                if let Some(until) = self
                    .resting_until(execution, &candidate.cooldown_key, &candidate.credits_key)
                    .await
                {
                    self.skipped.push(candidate.resting_reason(until));
                    continue;
                }
                // 値を解決できないキーを、キーなしで送って 401 にしない。
                if let Some(key) = &candidate.key
                    && !key_has_value(execution, &connection_name, key).await
                {
                    self.skipped.push(candidate.reason("no value"));
                    continue;
                }
                ready.push(candidate);
            }
            let last = ready.len().saturating_sub(1);
            for (index, candidate) in ready.iter_mut().enumerate() {
                candidate.more_keys = index < last;
            }
            self.keys.extend(ready);
        }
    }

    /// 候補のモデル別の鍵かキー全体の鍵が cooldown 中なら、その期限を返す。
    async fn resting_until(
        &self,
        execution: &ExecutionContext,
        cooldown_key: &Option<String>,
        credits_key: &Option<String>,
    ) -> Option<chrono::DateTime<chrono::Utc>> {
        let states = execution.state.pool_state.read().await;
        let now = chrono::Utc::now();
        [cooldown_key, credits_key]
            .into_iter()
            .flatten()
            .filter_map(|key| states.get(key).and_then(|state| state.cooldown_until))
            .filter(|until| *until > now)
            .max()
    }

    async fn select(
        &mut self,
        execution: &ExecutionContext,
        mut pending: Option<Pending>,
    ) -> Result<Selected, CandidateFailure> {
        let mut last_error = None;
        loop {
            let Pending {
                candidate,
                session,
                prepared,
            } = match pending.take() {
                Some(pending) => pending,
                None => {
                    let Some(candidate) = self.next(execution).await? else {
                        break;
                    };
                    let conversation = self
                        .fixed_conversation
                        .clone()
                        .unwrap_or_else(|| execution.conversation());
                    let mut session = execution.session(&conversation, Some(&candidate)).await?;
                    if let Some(id) = self.admitted_interaction
                        && let Some(detail) = &mut session.existing
                    {
                        detail.interactions.retain(|row| row.id != id);
                    }
                    let prepared = candidate
                        .prepare(execution, &session, Strategy::PreferNative)
                        .await;
                    Pending {
                        candidate,
                        session,
                        prepared,
                    }
                }
            };
            let prepared = match prepared {
                Ok(prepared) => prepared,
                Err(error)
                    if self.selection == Selection::Pool && error.status.is_server_error() =>
                {
                    // 準備の失敗は同じ alias の別のキーでも変わらないので、次の候補へ進む。
                    self.keys.clear();
                    last_error = Some(error.into());
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let mut prepared = prepared;
            let (attempt, reference, session_restarted, cwd) = loop {
                let reference = prepared.request.turn_reference.clone();
                let session_restarted = prepared.request.session_restarted.clone();
                let cwd = prepared.request.cwd.clone();
                let attempt = candidate
                    .try_start(execution, prepared, self.selection, self.cancel.clone())
                    .await?;
                if !matches!(attempt, Attempt::Carry) {
                    break (attempt, reference, session_restarted, cwd);
                }
                prepared = candidate
                    .prepare(execution, &session, Strategy::Carry)
                    .await?;
            };
            match attempt {
                Attempt::Carry => unreachable!("rewind retried above"),
                Attempt::Retry { failure, by_key } => {
                    // キーの上限以外の失敗は、同じ alias の残りのキーでも変わらない。次の候補へ進む。
                    if !by_key {
                        self.keys.clear();
                    }
                    last_error = Some(failure);
                }
                Attempt::Selected(stream) => {
                    // 起動できたモデルは、以前の 404 / 410 の記録を外す。
                    if let Some(model_ref) = candidate_model_ref(execution, &candidate.name)
                        && execution.state.model_listing.unavailable.clear(&model_ref)
                    {
                        crate::model_unavailable::apply(&execution.state).await;
                    }
                    execution.handoff_attempt.commit();
                    let session_event = session.event();
                    let mut record = execution.record(
                        &candidate.name,
                        Some(&candidate.name),
                        session.conversation,
                        session_event,
                    );
                    let alias = &execution.config.aliases[&candidate.name];
                    if let Some(key) = &candidate.key {
                        record.metadata[kotoyose_storage::meta::KEY_NAME] = json!(key);
                    }
                    // どの接続で動いたか (引き継ぎの判定に使う)。承諾を使った引き継ぎには印を残す。
                    let connection = &execution.config.connections[&alias.connection];
                    record.metadata["run_connection"] = json!({
                        "connection": alias.connection,
                        "provider": kotoyose_domain::SourceRun::of(connection).provider,
                        "data_policy": connection.data_policy,
                    });
                    if execution.body.handoff.is_some()
                        && super::handoff::consent_of(execution.body.selection.as_ref())
                    {
                        record.metadata["training_handoff_consent"] = json!(true);
                    }
                    record.metadata["rewind_target"] = json!({
                        "driver":execution.config.connections[&alias.connection].driver,
                        "model":alias.model,
                        "cwd":cwd,
                    });
                    // 実行する候補が決まった時点で 1 回だけ知らせる。以降の購読と付け直しでも同じ位置で再生される。
                    let stream: TurnStream = if execution.policy.is_none() {
                        Box::pin(
                            futures_util::stream::once(std::future::ready(
                                execution.run_target(&candidate.name),
                            ))
                            .chain(stream),
                        )
                    } else {
                        stream
                    };
                    return Ok(Selected {
                        reference,
                        session_restarted,
                        record,
                        cache_key: session.cache_key,
                        session_event,
                        stream,
                    });
                }
            }
        }
        // client には、候補の upstream のエラー文もイベントも返さない。
        if self.for_client && self.selection == Selection::Pool {
            return Err(super::chat_combo::generic_no_members().into());
        }
        Err(last_error.unwrap_or_else(|| {
            // alias のキーが全部使えないとき。client には手掛かりを返さない。
            if execution.combo.is_none() {
                return if self.for_client {
                    AppError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "model temporarily unavailable",
                    )
                } else {
                    AppError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        format!(
                            "no available API keys for '{}': {}",
                            execution.body.model,
                            self.skipped.join("; ")
                        ),
                    )
                }
                .into();
            }
            // client には、候補のモデルや cooldown の手掛かりを返さない。
            if self.for_client {
                super::chat_combo::generic_no_members().into()
            } else {
                super::chat_combo::no_members(&self.skipped).into()
            }
        }))
    }
}

/// 候補が選ばれずに終わったとき、その候補向けの grant を失効させる。
struct UnusedGrant(Option<(Arc<AppState>, Arc<Grant>)>);

impl UnusedGrant {
    fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for UnusedGrant {
    fn drop(&mut self) {
        if let Some((state, grant)) = self.0.take() {
            state.delegation.revoke(&grant.token);
        }
    }
}

enum Attempt {
    Carry,
    /// 次の候補 (または同じ alias の次のキー) でやり直す。`by_key` はキーの上限が理由のとき。
    Retry {
        failure: CandidateFailure,
        by_key: bool,
    },
    Selected(TurnStream),
}

impl Candidate {
    async fn prepare(
        &self,
        execution: &ExecutionContext,
        session: &CandidateSession,
        strategy: Strategy,
    ) -> Result<PreparedCandidate, AppError> {
        prepare_candidate(
            execution,
            CandidateRef {
                name: &self.name,
                key: self.key.as_deref(),
            },
            &session.conversation,
            &session.cache_key,
            session.existing.as_ref(),
            self.policy.as_ref(),
            strategy,
        )
        .await
    }

    async fn try_start(
        &self,
        execution: &ExecutionContext,
        mut prepared: PreparedCandidate,
        selection: Selection,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Attempt, CandidateFailure> {
        let native_rewind = prepared.request.fork_from.is_some()
            || (execution.body.rewind.is_some()
                && prepared.rewind_history == super::chat_prepare::RewindHistory::Included);
        let state = &execution.state;
        let timeout = std::time::Duration::from_secs(prepared.request.timeout_seconds);
        let secrets = std::mem::take(&mut prepared.output_secrets);
        // 札は起動に失敗すれば drop で失効し、成功すれば出力ストリームと一緒に生きる。
        let bridge_lease = prepared.bridge_lease.take();
        // 起動に失敗した (または別の候補へ移る) 候補の grant は、親 turn を待たずに失効させる。
        let unused_grant = UnusedGrant(prepared.grant.clone().map(|grant| (state.clone(), grant)));
        let cooldown_seconds = execution
            .combo
            .as_ref()
            .map_or(30, |run| run.cooldown_seconds);
        let connection = execution.config.aliases[&self.name].connection.clone();
        let mut stream = match start_candidate(execution, &self.name, prepared).await {
            Ok(stream) => {
                let alias = &execution.config.aliases[&self.name];
                let window = context_window_for(&execution.config, &alias.connection, &alias.model);
                let stream = fill_context_window(
                    guarded_cancellable_stream(stream, secrets, cancel),
                    window,
                );
                let state = state.clone();
                let connection = connection.clone();
                let key = self.key.clone();
                Box::pin(stream.then(move |event| {
                    let state = state.clone();
                    let connection = connection.clone();
                    let key = key.clone();
                    async move {
                        match (&event, &key) {
                            (TurnEvent::Error { code, .. }, _)
                                if code == "authentication_failed" =>
                            {
                                record_rejected(&state, &connection, key.as_deref()).await;
                            }
                            // 複数キーの接続は、成功したキーの拒否の印だけを消す。接続単位の状態には触れない。
                            (TurnEvent::Done { .. }, Some(key)) => {
                                crate::key_usage::set_status(
                                    &state,
                                    &connection,
                                    key,
                                    crate::key_usage::KeyStatus::Ok,
                                )
                                .await;
                            }
                            (TurnEvent::Done { .. }, None) => {
                                let cleared = state
                                    .auth_failures
                                    .write()
                                    .await
                                    .remove(&connection)
                                    .is_some();
                                if cleared {
                                    state.provider_cache.write().await.invalidate(&connection);
                                }
                            }
                            _ => {}
                        }
                        event
                    }
                })) as TurnStream
            }
            Err(error) => {
                if matches!(error, RuntimeError::AuthenticationFailed) {
                    self.record_rejected(state, &connection).await;
                }
                // 404 / 410 は model 側の問題。選択肢から外すため記録する (次の候補への retry は従来どおり)。
                if let RuntimeError::ModelUnavailable { status, reason } = &error
                    && let Some(model_ref) = candidate_model_ref(execution, &self.name)
                {
                    state
                        .model_listing
                        .unavailable
                        .mark(&model_ref, *status, reason.clone());
                    crate::model_unavailable::apply(state).await;
                }
                let message = kotoyose_runtime::redact::redact(&error.to_string(), &secrets);
                if native_rewind && !matches!(error, RuntimeError::Cancelled) {
                    tracing::warn!(%message, "native rewind start failed; carrying kept turns");
                    return Ok(Attempt::Carry);
                }
                let status = match error {
                    RuntimeError::ChildUnavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
                    _ => StatusCode::BAD_GATEWAY,
                };
                let failure = CandidateFailure {
                    http: AppError::new(status, &message),
                    event: Some(Box::new(error.event_with_message(message.clone()))),
                };
                let limit = Limit::of_error(&error);
                if let Some(limit) = limit {
                    self.rest(state, limit, &message, cooldown_seconds).await;
                }
                // combo は、やり直せる失敗なら次の候補へ。キーが残っていれば、alias でも上限のときだけ次のキーへ。
                let by_key = limit.is_some() && self.more_keys;
                if (selection == Selection::Pool && retryable_start_error(&error)) || by_key {
                    return Ok(Attempt::Retry { failure, by_key });
                }
                return Err(failure);
            }
        };
        let (buffered, first) =
            preflight(&mut stream, preflight_deadline(timeout), selection).await?;
        if native_rewind
            && buffered
                .iter()
                .all(|event| matches!(event, TurnEvent::Usage { .. }))
            && match &first {
                None => true,
                Some(TurnEvent::Error { code, .. }) => code != crate::turns::CANCELLED_CODE,
                _ => false,
            }
        {
            let message = match &first {
                Some(TurnEvent::Error { message, .. }) => message.as_str(),
                _ => "stream ended before output",
            };
            tracing::warn!(%message, "native rewind start failed; carrying kept turns");
            return Ok(Attempt::Carry);
        }
        if let Some(TurnEvent::Error {
            message,
            retryable: true,
            code,
        }) = &first
            && !matches!(
                code.as_str(),
                "capacity_exhausted" | "child_unavailable" | "authentication_failed"
            )
        {
            let limit = Limit::of_code(code);
            if let Some(limit) = limit {
                // 最初のイベントの Error は retry_after を持たないので、combo の cooldown_seconds を使う。
                self.rest(state, limit, message, cooldown_seconds).await;
            }
            let by_key = limit.is_some() && self.more_keys;
            if selection == Selection::Pool || by_key {
                return Ok(Attempt::Retry {
                    failure: CandidateFailure {
                        http: AppError::new(StatusCode::SERVICE_UNAVAILABLE, message),
                        event: first.map(Box::new),
                    },
                    by_key,
                });
            }
        }
        if first.is_none() || matches!(&first, Some(TurnEvent::Error { .. })) {
            execution.handoff_attempt.cleanup().await;
        }
        if let Some(key) = &self.cooldown_key {
            state
                .pool_state
                .write()
                .await
                .entry(key.clone())
                .or_default()
                .last_used = Some(chrono::Utc::now());
        }
        unused_grant.keep();
        let selected = futures_util::stream::iter(buffered.into_iter().chain(first)).chain(stream);
        Ok(Attempt::Selected(Box::pin(async_stream::stream! {
            let _lease = bridge_lease;
            futures_util::pin_mut!(selected);
            while let Some(event) = selected.next().await {
                yield event;
            }
        })))
    }
}

/// キーの値 (Secret の中身か環境変数) が解決できるか。
async fn key_has_value(execution: &ExecutionContext, connection: &str, key: &str) -> bool {
    let Some(entry) = execution
        .config
        .connections
        .get(connection)
        .and_then(|connection| {
            connection
                .auth
                .key_entries()
                .into_iter()
                .find(|entry| entry.name == key)
        })
    else {
        return false;
    };
    super::admin_provider_auth::resolve_secret(
        &execution.state,
        entry.secret.as_deref(),
        entry.env.as_deref(),
    )
    .await
    .is_some()
}

impl Candidate {
    fn reason(&self, what: &str) -> String {
        let key = self
            .key
            .as_deref()
            .map(|key| format!(" (key {key})"))
            .unwrap_or_default();
        format!("{}{key}: {what}", self.label)
    }

    fn resting_reason(&self, until: chrono::DateTime<chrono::Utc>) -> String {
        self.reason(&format!("cooling down until {}", until.to_rfc3339()))
    }

    /// 認証の失敗を記録する。`keys` を持つ接続は、そのキーの状態だけを更新する。
    async fn record_rejected(&self, state: &AppState, connection: &str) {
        record_rejected(state, connection, self.key.as_deref()).await;
    }

    /// キーの上限に当たった候補を休ませる。429 はモデル別、402 はキー全体の鍵。
    async fn rest(&self, state: &AppState, limit: Limit, message: &str, default_seconds: u64) {
        let (key, seconds) = match limit {
            Limit::Rate(after) => (&self.cooldown_key, after.unwrap_or(default_seconds)),
            Limit::Credits(after) => (
                &self.credits_key,
                after.unwrap_or(DEFAULT_CREDITS_REST_SECONDS),
            ),
        };
        if let Some(key) = key {
            cooldown(state, key, message, seconds).await;
        }
    }
}

/// 認証の失敗の記録先。`keys` を持つ接続はキー単位、1 本の接続は接続単位 (`auth_failures`)。
pub(crate) async fn record_rejected(state: &AppState, connection: &str, key: Option<&str>) {
    match key {
        Some(key) => {
            crate::key_usage::set_status(
                state,
                connection,
                key,
                crate::key_usage::KeyStatus::Rejected,
            )
            .await;
        }
        None => {
            state
                .auth_failures
                .write()
                .await
                .insert(connection.to_owned(), std::time::Instant::now());
        }
    }
}

impl ExecutionContext {
    /// turn の会話キー。呼び出し側が決めたキーを使い、無いときだけ履歴から導く。
    fn conversation(&self) -> String {
        self.configured_conversation.clone().unwrap_or_else(|| {
            fallback_conversation(&self.owner, &self.body.model, &self.body.messages)
        })
    }

    async fn session(
        &self,
        conversation: &str,
        candidate: Option<&Candidate>,
    ) -> Result<CandidateSession, AppError> {
        let cache_key = candidate
            .map(|candidate| {
                kotoyose_storage::ResumeKey::encode(&self.owner, conversation, &candidate.name)
            })
            .unwrap_or_default();
        let existing = self
            .state
            .sessions
            .get_session_detail(conversation, None, None, Some(&self.owner))
            .await?;
        Ok(CandidateSession {
            conversation: conversation.into(),
            cache_key,
            existing,
        })
    }

    /// 実行する alias の `run_target` イベント。combo の候補はその候補のモデル参照、
    /// 一時的な組み合わせは選んだモデル参照、保存済みの alias はその接続と model から作る。
    fn run_target(&self, name: &str) -> TurnEvent {
        let alias = &self.config.aliases[name];
        let combo = self.combo.as_ref();
        let model_ref = match (
            combo.and_then(|run| run.targets.get(name)),
            &self.composition,
        ) {
            (Some(target), _) => target.model_ref.clone(),
            (None, Composition::Adhoc { model, .. }) => model.clone(),
            (None, Composition::Named) => {
                alias_model_ref(&self.config, alias).unwrap_or_else(|| alias.model.clone())
            }
        };
        TurnEvent::RunTarget {
            model_ref,
            connection: alias.connection.clone(),
            combo: combo.map(|run| run.combo.clone()),
        }
    }

    fn turn_settings(&self) -> crate::delegation::TurnSettings {
        crate::delegation::TurnSettings {
            model: self.body.model.clone(),
            selection: self
                .body
                .selection
                .as_ref()
                .map(|selection| json!(selection)),
            reasoning_effort: self.body.reasoning_effort.clone(),
            cwd: self.body.cwd.clone(),
            approvals: super::chat_headers::flag(&self.headers, "x-kotoyose-approvals"),
        }
    }

    /// 親は再起床用の設定を、子は委譲元の情報を残す。
    fn record_metadata(&self) -> serde_json::Value {
        let mut metadata = json!({"messages": &self.body.messages});
        if let Some(origin) = self.origin.metadata() {
            metadata
                .as_object_mut()
                .expect("object")
                .extend(origin.as_object().expect("object").clone());
        }
        if !self.origin.is_child() {
            metadata[kotoyose_storage::meta::TURN_SETTINGS] = json!(self.turn_settings());
        }
        metadata
    }

    fn record(
        &self,
        model: &str,
        alias: Option<&str>,
        conversation: String,
        session_event: &str,
    ) -> InteractionRecord {
        let provider = alias.map(|name| {
            let connection = &self.config.connections[&self.config.aliases[name].connection];
            connection
                .provider
                .clone()
                .unwrap_or_else(|| format!("{:?}", connection.driver).to_lowercase())
        });
        InteractionRecord {
            received_at: self.received_at,
            conversation_key: Some(conversation),
            api_key_name: Some(self.owner.clone()),
            model: model.into(),
            provider,
            prompt: extract_prompt_text(&self.body.messages),
            streamed: self.body.stream || matches!(self.delivery, Delivery::Detached),
            session_event: Some(session_event.into()),
            metadata: self.record_metadata(),
            ..Default::default()
        }
    }
}
/// 候補 alias のモデル参照。`available_models` と同じ鍵 (provider は正規名) にそろえる。
fn candidate_model_ref(execution: &ExecutionContext, alias: &str) -> Option<String> {
    let alias = execution.config.aliases.get(alias)?;
    let raw = kotoyose_domain::alias_model_ref(&execution.config, alias)?;
    Some(
        kotoyose_domain::ModelRef::parse(&raw)
            .ok()?
            .canonical()
            .to_string(),
    )
}

fn retryable_start_error(error: &RuntimeError) -> bool {
    !matches!(
        error,
        RuntimeError::AuthenticationFailed
            | RuntimeError::CapacityExhausted
            | RuntimeError::ChildUnavailable(_)
            | RuntimeError::Cancelled
    )
}

pub(crate) async fn cooldown(state: &AppState, key: &str, message: &str, seconds: u64) {
    let mut states = state.pool_state.write().await;
    // 期限切れの cooldown は外し、1 日以上使われていない候補の行は捨てる。
    let now = chrono::Utc::now();
    for entry in states.values_mut() {
        if entry.cooldown_until.is_some_and(|until| until <= now) {
            entry.cooldown_until = None;
            entry.last_error = None;
        }
    }
    states.retain(|_, entry| {
        entry.cooldown_until.is_some()
            || entry
                .last_used
                .is_some_and(|used| now - used < chrono::Duration::days(1))
    });
    let entry = states.entry(key.into()).or_default();
    entry.cooldown_until = Some(
        chrono::Duration::try_seconds(i64::try_from(seconds).unwrap_or(i64::MAX))
            .and_then(|duration| chrono::Utc::now().checked_add_signed(duration))
            .unwrap_or(chrono::DateTime::<chrono::Utc>::MAX_UTC),
    );
    entry.last_error = Some(message.into());
}
