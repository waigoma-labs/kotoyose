mod attempt;
use attempt::Attempt;
pub(crate) use attempt::{cooldown, record_rejected};

use super::{
    chat_candidates::Selection,
    chat_context::{ExecutionContext, extract_prompt_text, fallback_conversation},
    chat_headers::{Delivery, EventFrames},
    chat_prepare::{CandidateRef, PreparedCandidate, policy_for_place, prepare_candidate},
    chat_selection::Composition,
    chat_turn::{StartFailure, TurnOrigin},
    rewind::Strategy,
    transcript::{RecordedRoute, Recording, record_stream},
    turns::{Admission, Launched, Selected},
};
use crate::{
    delegation::{prepend_notices, render_notices},
    error::AppError,
};
use axum::{http::StatusCode, response::Response};
use futures_util::StreamExt;
use kotoyose_domain::{
    AuthConfig, ClientPolicy, Placement, TurnEvent, alias_model_ref, policy::authorize_alias,
};
use kotoyose_runtime::TurnStream;
use kotoyose_storage::InteractionRecord;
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
    cached_history: Option<Option<Arc<[InteractionRecord]>>>,
    /// デタッチ実行時のキャンセル通知。ガードが保留テキストを流してから終了するために渡す。
    cancel: Option<tokio::sync::watch::Receiver<bool>>,
    /// デタッチ実行中の turn。起動のたびに steer の受け口をここから作って driver へ渡す。
    live: Option<Arc<crate::turns::LiveTurn>>,
    /// どの候補の接続も、データポリシーが workspace の内容 (コマンドの出力) を渡せるか。
    /// 起動後にどの候補へ落ちても渡してよいときだけ真にする (pool では 1 つでも制限があれば偽)。
    command_output_allowed: bool,
    /// 起動を試した候補の接続のうち最も厳しい `data_policy`。落ちた候補にも依頼は渡りうる。
    strictest_sent: Option<kotoyose_domain::DataPolicy>,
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
    policy: Option<Arc<ClientPolicy>>,
}

struct CandidateSession {
    conversation: String,
    cache_key: String,
    existing: Option<Arc<[InteractionRecord]>>,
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
        // 再開は止まった turn のモデルのセッションなので、別の候補へは移らない。
        let names: Vec<_> = match &execution.origin {
            super::chat_turn::TurnOrigin::Resume(resumption) => names
                .into_iter()
                .filter(|(name, _)| *name == resumption.candidate)
                .collect(),
            _ => names,
        };
        let command_output_allowed = super::chat_candidates::candidates_allow_capabilities(
            &execution.config,
            names.iter().map(|(name, _)| name.as_str()),
            execution.combo.as_ref(),
        );
        Self {
            command_output_allowed,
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
            cached_history: None,
            cancel: None,
            live: None,
            strictest_sent: None,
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
    execution: ExecutionContext,
    work: crate::work_gauge::WorkGuard,
) -> Result<Response, AppError> {
    let links = execution.links.clone();
    // 重ねた分だけ future が大きくなるので、箱に入れる (既定のスタックで溢れないように)。
    let result = Box::pin(run_linked(execution, work)).await;
    // 始まらなかった送信は、実在しない会話に結び付きを残さない。
    match &result {
        Ok(_) => links.keep(),
        Err(_) => links.undo().await,
    }
    result
}

async fn run_linked(
    mut execution: ExecutionContext,
    work: crate::work_gauge::WorkGuard,
) -> Result<Response, AppError> {
    check_effort(&execution)?;
    let events = EventFrames::from_headers(&execution.headers);
    let mut candidates = Candidates::new(&mut execution);
    match execution.delivery {
        Delivery::Attached => {
            super::chat_files::link(
                &execution.state,
                &execution.conversation(),
                &execution.files,
                &execution.links,
            )
            .await?;
            let result = candidates.select(&execution, None).await;
            if result.is_err() {
                execution.handoff_attempt.cleanup().await;
            }
            let Selected {
                route,
                conversation,
                key,
                session_event,
                stream,
            } = result.map_err(|failure| failure.http)?;
            let record = execution.attached_record(&route, conversation, key, session_event);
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
            let stream = record_stream(
                execution.state,
                stream,
                Recording::Attached(Box::new(record)),
                Arc::new(std::sync::OnceLock::from(route)),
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
        && execution.origin.side().is_none()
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
    execution: ExecutionContext,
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
    // 予約を持っているうちに、始まらなかった turn の結び付きを外す。
    let held = lease.clone();
    let links = execution.links.clone();
    let result = Box::pin(admit_locked(
        execution,
        candidates,
        first,
        conversation,
        lease,
    ))
    .await;
    match &result {
        Ok(_) => links.keep(),
        Err(_) => links.undo().await,
    }
    drop(held);
    result
}

async fn admit_locked(
    mut execution: ExecutionContext,
    mut candidates: Candidates,
    first: Option<Candidate>,
    conversation: String,
    lease: crate::turns::ConversationLease,
) -> Result<Launched, StartFailure> {
    let state = execution.state.clone();
    // サイドチャットは元の会話の脇の質問。通知・キュー・起床・作業フォルダに触れない。
    let is_side = execution.origin.side().is_some();
    let is_parent =
        execution.owner == crate::ADMIN_OWNER && !execution.origin.is_child() && !is_side;
    let is_wake = matches!(execution.origin, TurnOrigin::Wake { .. });
    let is_resume = matches!(execution.origin, TurnOrigin::Resume(_));
    // 始められない再開は記録しない。止まった turn の失敗がそのまま残る。
    if is_resume && first.is_none() {
        return Err(AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "the model of the interrupted turn is not available",
        )
        .into());
    }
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
    // agent が作業フォルダを変えた後は、画面や前の turn の古い cwd で戻さない。
    if is_parent && execution.policy.is_none() {
        let server_built =
            is_wake || is_resume || matches!(execution.origin, TurnOrigin::Queued { .. });
        state
            .folder_moves
            .refresh(
                &state.sessions,
                &conversation,
                &mut execution.body.cwd,
                server_built,
            )
            .await
            .map_err(AppError::from)?;
    }
    if is_wake && notices.is_empty() {
        return Err(StartFailure::NothingToDeliver);
    }
    // 通知のコマンドの出力は、受け取る turn の接続のデータポリシーが許すときだけ入れる。
    let output_allowed = candidates.command_output_allowed;
    prepend_notices(
        &mut execution.body.messages,
        &render_notices(notices, output_allowed),
    );
    let session = execution.session(&conversation, first.as_ref()).await?;
    let session_event = session.event();
    candidates.cached_history = Some(session.existing.clone());
    let pending = if let Some(candidate) = first {
        let prepared = candidate
            .prepare(&execution, &session, Strategy::PreferNative)
            .await;
        if let Err(error) = &prepared
            && (is_resume || error.status.is_client_error())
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
    // 予約の中で結び付けるので、この会話の削除とは重ならない。断った送信には結び付きを残さないように、
    // 準備が通ってから結び付け、そのあとで実体を確かめ直す (消えたパスを agent へ渡さない)。
    super::chat_files::link(&state, &conversation, &execution.files, &execution.links).await?;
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
        alias.as_deref().map(|name| execution.provider(name)),
        conversation.clone(),
        session_event,
    );
    if !notices.is_empty() {
        record.metadata[kotoyose_storage::meta::NOTICES] = json!(
            notices
                .iter()
                .map(|notice| notice.meta())
                .collect::<Vec<_>>()
        );
    }
    // 起床・再開と、溜めた文のまとめ送り (保存済みの設定から組むので、書き戻すと古い値が残る) は保存しない。
    if !is_wake && !is_resume && !is_side && !matches!(execution.origin, TurnOrigin::Queued { .. })
    {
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
    let chain = match &execution.origin {
        TurnOrigin::Wake { chain } => *chain,
        TurnOrigin::Resume(resumption) => resumption.wake_chain,
        _ => 0,
    };
    let admission = Admission {
        record,
        context,
        lease,
        session_event,
        resolved_alias: alias,
        origin_child: execution.origin.is_child(),
        turn_settings: parent_settings.as_ref().map(|settings| json!(settings)),
        grants: execution.grants.clone(),
    };
    // 終了の決着 (`settle`) が済むまで、会話を「決着待ち」にする。予約を持っているうちに印を付け、
    // turn が起動直後に終わっても、追加メッセージの挿入が結末を見逃さないようにする。
    let queue_guard = is_parent.then(|| state.queue.begin(&owner, &conversation));
    let previous_parent = parent_settings.map(|settings| {
        state
            .delegation
            .parent_started(&owner, &conversation, settings, chain)
    });
    let launched = super::turns::launch(
        state.clone(),
        admission,
        move |interaction_id, cancel, live| async move {
            candidates.admitted_interaction = Some(interaction_id);
            candidates.cancel = Some(cancel);
            candidates.live = Some(live);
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
    // 利用者の返事を待たずに会話が進んだので、利用制限の後の再開を聞くのはやめる。
    if is_wake {
        state.delegation.cancel_resume(&conversation).await;
    }
    if let Some(taken) = taken {
        if !is_wake {
            state.delegation.clear_hold(&owner, &conversation);
        }
        let turn = launched.turn.clone();
        state
            .delegation
            .project_approvals(&owner, &conversation, &turn, &state.approvals);
        let taken = taken.commit();
        // 承認の求めに答えられるのは、この turn だけ (通知と同じ判定で、道具の中身を含めたか)。
        state
            .delegation
            .mark_approvals_taken(&taken, &turn.turn_id, output_allowed);
        // 通知が無ければ、終了イベントの公開時に通常どおり予約を解放する。
        let settlement_lease = settlement_lease.filter(|_| !taken.is_empty());
        let state = state.clone();
        let queue_guard = queue_guard.expect("a parent turn has a settle guard");
        tokio::spawn(async move {
            state
                .delegation
                .settle(
                    &state,
                    &owner,
                    &conversation,
                    turn,
                    taken,
                    crate::delegation::Settlement {
                        lease: settlement_lease,
                        queue: queue_guard,
                    },
                )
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
            let policy = policy.map(Arc::new);
            let alias = &execution.config.aliases[&name];
            let label = target.map_or_else(
                || alias_model_ref(&execution.config, alias).unwrap_or_else(|| alias.model.clone()),
                |target| target.model_ref.clone(),
            );
            let (connection_name, model_ref) = match target {
                Some(target) => (&target.connection, target.canonical_ref.clone()),
                None => (&alias.connection, super::chat_combo::canonical_ref(&label)),
            };
            let connection = &execution.config.connections[connection_name];
            // 設定の順で参照を借り、キーごとの設定リストの複製と再検索を避ける。
            let entries = match &connection.auth {
                AuthConfig::ApiKey {
                    keys: Some(keys), ..
                } => match pinned {
                    Some(key) => {
                        let Some(entry) = keys.iter().find(|entry| entry.name == key) else {
                            self.skipped.push(format!("{label} (key {key}): no value"));
                            continue;
                        };
                        vec![Some(entry)]
                    }
                    None => keys.iter().map(Some).collect(),
                },
                _ => vec![None],
            };
            for entry in entries {
                let key = entry.map(|entry| entry.name.clone());
                // combo の候補と複数キーの接続だけが cooldown の鍵を持つ。1 本の alias は今までどおり持たない。
                let tracked = target.is_some() || key.is_some();
                let cooldown_key = tracked.then(|| {
                    kotoyose_domain::resolve::key_cooldown_key(
                        &model_ref,
                        connection_name,
                        key.as_deref(),
                    )
                });
                let credits_key = tracked.then(|| {
                    kotoyose_domain::resolve::key_wide_cooldown_key(connection_name, key.as_deref())
                });
                let candidate = Candidate {
                    name: name.clone(),
                    key,
                    label: label.clone(),
                    more_keys: true,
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
                if let Some(entry) = entry
                    && super::admin_provider_auth::resolve_secret(
                        &execution.state,
                        entry.secret.as_deref(),
                        entry.env.as_deref(),
                    )
                    .await
                    .is_none()
                {
                    self.skipped.push(candidate.reason("no value"));
                    continue;
                }
                self.keys.push_back(candidate);
            }
            if let Some(last) = self.keys.back_mut() {
                last.more_keys = false;
            }
        }
    }

    /// 候補のモデル別の鍵かキー全体の鍵が cooldown 中なら、その期限を返す。
    async fn resting_until(
        &self,
        execution: &ExecutionContext,
        cooldown_key: &Option<String>,
        credits_key: &Option<String>,
    ) -> Option<chrono::DateTime<chrono::Utc>> {
        if cooldown_key.is_none() && credits_key.is_none() {
            return None;
        }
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
                    let existing = match &self.cached_history {
                        Some(history) => history.clone(),
                        None => {
                            let mut rows = execution
                                .state
                                .sessions
                                .session_history(
                                    &conversation,
                                    None,
                                    None,
                                    &[Some(&execution.owner)],
                                )
                                .await
                                .map_err(AppError::from)?;
                            if let Some(id) = self.admitted_interaction {
                                rows.retain(|row| row.id != id);
                            }
                            let history =
                                (!rows.is_empty()).then(|| Arc::<[InteractionRecord]>::from(rows));
                            self.cached_history = Some(history.clone());
                            history
                        }
                    };
                    let session = CandidateSession {
                        conversation: conversation.clone(),
                        cache_key: kotoyose_storage::ResumeKey::encode(
                            &execution.owner,
                            &conversation,
                            &candidate.name,
                        ),
                        existing,
                    };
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
            let (attempt, reference, session_restarted, cwd, effort, resumed, forgets) = loop {
                let reference = prepared.request.turn_reference.clone();
                let cwd = prepared.request.cwd.clone();
                let effort = prepared.request.reasoning_effort.clone();
                // 受け口は起動 1 回ごとに 1 つ、dispatch の直前に作る (再準備のあとも同じ)。
                // サイドチャットは途中指示を受けない。
                prepared.request.steer = self
                    .live
                    .as_ref()
                    .filter(|_| execution.origin.side().is_none())
                    .map(|live| live.steer_inbox());
                // CLI がセッション ID を知らせたら保存し、turn が途中で止まっても続けられるようにする。
                let sink = self
                    .live
                    .as_ref()
                    .map_or_else(Default::default, |live| live.session_sink());
                sink.send_replace(None);
                if prepared.keeps_session {
                    prepared.request.session_restarted.connect(sink);
                }
                let session_restarted = prepared.request.session_restarted.clone();
                let resumed = prepared
                    .keeps_session
                    .then(|| prepared.request.resume_session_id.clone())
                    .flatten();
                let forgets = prepared.forgets_history;
                let (_, policy) = ran_on(&execution.config, &candidate.name);
                self.strictest_sent = Some(match self.strictest_sent {
                    Some(sent) if kotoyose_domain::policy_allows(policy, sent) => sent,
                    _ => policy,
                });
                let attempt = candidate
                    .try_start(execution, prepared, self.selection, self.cancel.clone())
                    .await?;
                if !matches!(attempt, Attempt::Carry) {
                    break (
                        attempt,
                        reference,
                        session_restarted,
                        cwd,
                        effort,
                        resumed,
                        forgets,
                    );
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
                    let alias = &execution.config.aliases[&candidate.name];
                    let (connection_name, data_policy) = ran_on(&execution.config, &candidate.name);
                    let mut route = RecordedRoute {
                        reference,
                        session_restarted,
                        cache_key: session.cache_key,
                        provider: execution.provider(&candidate.name),
                        model: candidate.name.clone(),
                        // 一時 alias や combo の動いた候補も、実行時の設定から引ける。
                        connection: connection_name,
                        data_policy,
                        strictest_policy: self.strictest_sent.unwrap_or(data_policy),
                        target: json!({
                            "driver": execution.config.connections[&alias.connection].driver,
                            "model": alias.model,
                            // 利用制限の戻る時刻を、どの接続に聞くか。
                            "connection": alias.connection,
                            "cwd": cwd,
                            // サイドチャットが元の会話の実行先を固定するのに使う。
                            "effort": effort,
                            "place": alias.place,
                        }),
                    };
                    // Child は turn の途中で ID を知らせないので、引き継いだセッションを残す。
                    if let (Placement::Child(_), Some(session)) = (&alias.place, resumed) {
                        route.target["child_session"] = json!(session);
                    }
                    // 実行する候補が決まった時点で 1 回だけ知らせる。以降の購読と付け直しでも同じ位置で再生される。
                    let stream: TurnStream = if execution.policy.is_none() {
                        Box::pin(
                            futures_util::stream::iter(
                                std::iter::once(execution.run_target(&candidate.name)).chain(
                                    forgets.then(|| TurnEvent::Warning {
                                        message: kotoyose_runtime::FORGOTTEN_HISTORY.into(),
                                    }),
                                ),
                            )
                            .chain(stream),
                        )
                    } else {
                        stream
                    };
                    return Ok(Selected {
                        route,
                        conversation: session.conversation,
                        key: candidate.key,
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
            session.existing.as_deref().unwrap_or_default(),
            self.policy.as_deref(),
            strategy,
        )
        .await
    }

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
            .session_history(conversation, None, None, &[Some(&self.owner)])
            .await?;
        Ok(CandidateSession {
            conversation: conversation.into(),
            cache_key,
            existing: (!existing.is_empty()).then(|| Arc::<[InteractionRecord]>::from(existing)),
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
        if !self.origin.is_child() && self.origin.side().is_none() {
            metadata[kotoyose_storage::meta::TURN_SETTINGS] = json!(self.turn_settings());
        }
        // 画面が札を戻すのはこの一覧だけ (本文の `<attached_file>` は打てるので信用しない)。
        if !self.files.is_empty() {
            metadata[kotoyose_storage::meta::ATTACHED_FILES] = self
                .files
                .iter()
                .map(|file| {
                    json!({
                        "id": file.record.id,
                        "name": file.record.name,
                        "size": file.record.size,
                        "machine": file.record.machine,
                    })
                })
                .collect();
        }
        metadata
    }

    fn provider(&self, alias: &str) -> String {
        let connection = &self.config.connections[&self.config.aliases[alias].connection];
        connection
            .provider
            .clone()
            .unwrap_or_else(|| format!("{:?}", connection.driver).to_lowercase())
    }

    // detached は候補選択の前に保存済み。本文と添付を含む記録をここで作るのは attached だけ。
    fn attached_record(
        &self,
        route: &RecordedRoute,
        conversation: String,
        key: Option<String>,
        session_event: &str,
    ) -> InteractionRecord {
        let mut record = self.record(
            &route.model,
            Some(route.provider.clone()),
            conversation,
            session_event,
        );
        if let Some(key) = key {
            record.metadata[kotoyose_storage::meta::KEY_NAME] = serde_json::Value::String(key);
        }
        let alias = &self.config.aliases[&route.model];
        let connection = &self.config.connections[&alias.connection];
        record.metadata["run_connection"] = json!({
            "connection": alias.connection,
            "provider": kotoyose_domain::SourceRun::of(connection).provider,
            "data_policy": connection.data_policy,
        });
        if self.body.handoff.is_some() && super::handoff::consent_of(self.body.selection.as_ref()) {
            record.metadata["training_handoff_consent"] = json!(true);
        }
        record.metadata["rewind_target"] = route.target.clone();
        record
    }

    fn record(
        &self,
        model: &str,
        provider: Option<String>,
        conversation: String,
        session_event: &str,
    ) -> InteractionRecord {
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

/// 動いた候補の alias が使う接続の名前と `data_policy`。
///
/// 保存設定ではなく実行時の設定 (`execution.config`) から引く。Console の一時 alias (`adhoc:…`) や
/// combo の動いた候補、Child の接続 (`on: child:<x>`) も、ここに入っているので同じ引き方で取れる。
fn ran_on(
    config: &kotoyose_domain::ConfigV2,
    alias_name: &str,
) -> (String, kotoyose_domain::DataPolicy) {
    let name = config.aliases[alias_name].connection.clone();
    let data_policy = config.connections[&name].data_policy;
    (name, data_policy)
}

#[cfg(test)]
mod ran_on_tests {
    use super::ran_on;
    use kotoyose_domain::{Alias, AuthConfig, ConfigV2, Connection, DataPolicy, Driver, Placement};

    fn connection(on: Placement, data_policy: DataPolicy) -> Connection {
        Connection {
            driver: Driver::Openai,
            auth: AuthConfig::LocalLlm {
                base_url: "http://localhost:9".into(),
            },
            on,
            provider: None,
            data_policy,
            show_quota: false,
            artifacts: false,
            env: Default::default(),
        }
    }

    fn alias(connection: &str) -> Alias {
        Alias {
            connection: connection.into(),
            model: "m".into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_connection_and_policy_come_from_the_runtime_config_for_every_kind_of_alias() {
        let mut config = ConfigV2::default();
        config.connections.insert(
            "strict".into(),
            connection(Placement::Local, DataPolicy::NoTraining),
        );
        config.connections.insert(
            "open".into(),
            connection(Placement::Local, DataPolicy::TrainingAllowed),
        );
        config.connections.insert(
            "kid".into(),
            connection(Placement::Child("laptop".into()), DataPolicy::Unknown),
        );
        // 保存された alias、Console の一時 alias、combo の動いた候補 (これも一時 alias)、Child の alias。
        for (name, connection, policy) in [
            ("named", "strict", DataPolicy::NoTraining),
            (
                "adhoc:openai/m/coding/host",
                "open",
                DataPolicy::TrainingAllowed,
            ),
            (
                "adhoc:openai/second/-/host",
                "open",
                DataPolicy::TrainingAllowed,
            ),
            ("child-alias", "kid", DataPolicy::Unknown),
        ] {
            config.aliases.insert(name.into(), alias(connection));
            assert_eq!(
                ran_on(&config, name),
                (connection.to_owned(), policy),
                "{name}"
            );
        }
    }
}
