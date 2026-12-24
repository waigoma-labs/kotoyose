pub(crate) use super::chat_prepare::{expand_host_alias_paths, policy_for_place};
use super::{
    chat_candidates::candidates, chat_context::ExecutionContext, chat_headers::Delivery,
    chat_turn::TurnOrigin,
};
use crate::{
    auth::{ApiKeyPrincipal, RequireAdmin},
    error::AppError,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, request::Parts},
    response::Response,
};
use kotoyose_domain::{ApprovalAnswer, ApprovalDecision, ClientPolicy, approval::ToolClass};
use kotoyose_protocol::ChatCompletionRequest;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) fn require_admin_csrf(parts: &Parts) -> Result<(), AppError> {
    crate::auth::enforce_csrf(parts)
        .map_err(|_| AppError::new(StatusCode::FORBIDDEN, "CSRF verification failed"))
}
pub async fn client(
    principal: ApiKeyPrincipal,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(mut body): Json<ChatCompletionRequest>,
) -> Result<Response, AppError> {
    // 組み合わせと承認の上書きは Console (管理 API) だけが使える。
    body.selection = None;
    body.handoff = None;
    body.rewind = None;
    body.files = None;
    execute(
        state,
        Some(principal.policy),
        principal.key.name,
        headers,
        body,
        Delivery::Attached,
    )
    .await
}
pub async fn admin(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<ChatCompletionRequest>,
) -> Result<Response, AppError> {
    require_admin_csrf(&parts)?;
    let delivery = Delivery::from_headers(&parts.headers);
    let run = execute(
        state,
        None,
        crate::ADMIN_OWNER.into(),
        parts.headers,
        body,
        delivery,
    );
    match delivery {
        Delivery::Attached => run.await,
        // ドライバーの起動中に HTTP が切れても、会話の登録まで続ける。
        Delivery::Detached => tokio::spawn(run).await.map_err(|error| {
            tracing::error!(%error, "detached turn setup failed");
            AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "turn setup failed")
        })?,
    }
}
pub(super) async fn execute(
    state: Arc<AppState>,
    policy: Option<ClientPolicy>,
    owner: String,
    headers: HeaderMap,
    body: ChatCompletionRequest,
    delivery: Delivery,
) -> Result<Response, AppError> {
    let work = state
        .work
        .enter()
        .map_err(crate::work_gauge::Draining::http)?;
    let execution = prepare(
        state,
        policy,
        owner,
        headers,
        body,
        delivery,
        TurnOrigin::Direct,
    )
    .await?;
    super::chat_execution::run(execution, work).await
}

/// 入力の検査、設定の確定、候補と会話キーの決定まで行う。HTTP 経路と `start_turn` が共有する。
pub(super) async fn prepare(
    state: Arc<AppState>,
    policy: Option<ClientPolicy>,
    owner: String,
    headers: HeaderMap,
    mut body: ChatCompletionRequest,
    delivery: Delivery,
    origin: TurnOrigin,
) -> Result<ExecutionContext, AppError> {
    let received_at = chrono::Utc::now();
    // 現行 TurnRequest に token 上限を渡す契約がないため、指定を黙って無視しない。
    if body.max_tokens.is_some() {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "max_tokens is not supported by the current runtime contract",
        ));
    }
    // Wake は会話を予約してから通知だけで本文を組み立てられる。
    if body.messages.is_empty() && !matches!(origin, TurnOrigin::Wake { .. }) {
        return Err(AppError::new(
            StatusCode::BAD_REQUEST,
            "messages cannot be empty",
        ));
    }
    let mut config = state.config.read().await.clone();
    super::chat_prepare::apply_delegated_place(&mut config, &origin, &body);
    if let Some(side) = origin.side() {
        side.install(&mut config);
    }
    // 管理 API の組み合わせは、保存されない一時 alias として複製した設定にだけ加える。
    let composition = match policy {
        None => super::chat_selection::apply(&mut config, &mut body)?,
        Some(_) => super::chat_selection::Composition::Named,
    };
    // combo を指す alias は、候補ごとの一時 alias に展開する。候補の effort は combo が決める。
    // client は展開の前に認可し、許可のない combo の 503 の理由を見せない。
    if let Some(policy) = &policy
        && super::chat_combo::is_combo_alias(&config, &body.model)
    {
        kotoyose_domain::authorize_alias(policy, &body.model, &config).map_err(AppError::from)?;
    }
    let combo = match super::chat_combo::expand(&mut config, &body.model) {
        // client には候補の理由を返さない。
        Err(error) if policy.is_some() && error.status == StatusCode::SERVICE_UNAVAILABLE => {
            return Err(super::chat_combo::generic_no_members());
        }
        other => other?,
    };
    expand_host_alias_paths(&mut config);
    let names = match &combo {
        Some(run) => {
            body.reasoning_effort = None;
            run.names()
        }
        None => candidates(&config, &body.model)?,
    };
    reject_unsupported_auto(&state, &config, &names)?;
    let files = attach(
        &state,
        &policy,
        &owner,
        &origin,
        &mut body,
        (&config, &names, combo.as_ref()),
    )
    .await?;
    check_child_history(
        &state,
        &policy,
        &owner,
        &origin,
        &headers,
        &body,
        (&config, &names, combo.as_ref()),
    )
    .await?;
    // 保存済みのセッション許可は管理 API の turn だけが受け取る。
    let requested_approval = body
        .selection
        .as_ref()
        .and_then(|selection| selection.approval);
    // 会話キーは turn ごとに 1 度だけ決める。pool は cooldown で候補が変わっても設定上の先頭候補で決まる。
    let configured_conversation = super::chat_context::configured_conversation(
        &headers,
        &config,
        names.first().map(String::as_str),
    );
    // サイドチャットの会話へ道具のある turn を足させない。
    if policy.is_none()
        && origin.side().is_none()
        && let Some(conversation) = &configured_conversation
        && state.sessions.side_parent(conversation).await?.is_some()
    {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "this conversation is a side chat; ask through /admin/chat/side",
        ));
    }
    // 利用者がこの会話を操作したら、再起動で止まった turn の自動再開はやめる。
    if policy.is_none()
        && owner == crate::ADMIN_OWNER
        && matches!(origin, TurnOrigin::Direct | TurnOrigin::Queued { .. })
    {
        let rewound = body
            .rewind
            .as_ref()
            .and_then(|rewind| rewind["source_session"].as_str());
        for conversation in configured_conversation
            .as_deref()
            .into_iter()
            .chain(rewound)
        {
            state.delegation.cancel_resume(conversation).await;
        }
    }
    let session_grants = match (&policy, &configured_conversation) {
        (None, Some(conversation)) => {
            super::chat_context::load_session_grants(&state, conversation, requested_approval)
                .await?
        }
        _ => Default::default(),
    };
    let grants = super::chat_delegation::TurnGrants::new(state.delegation.clone());
    Ok(ExecutionContext {
        default_timeout_seconds: None,
        received_at,
        state,
        policy,
        owner,
        headers,
        body,
        delivery,
        config,
        names,
        combo,
        composition,
        configured_conversation,
        session_grants,
        origin,
        grants,
        handoff_attempt: Default::default(),
        files,
        links: Default::default(),
    })
}

/// キューの項目の添付を、送るときと同じ組み立てで確かめる。`body` の `files` が対象。
pub(crate) async fn check_queued_files(
    state: Arc<AppState>,
    body: ChatCompletionRequest,
    child_consent: bool,
) -> Result<Vec<super::chat_files::Attached>, AppError> {
    let execution = prepare(
        state,
        None,
        crate::ADMIN_OWNER.into(),
        HeaderMap::new(),
        body,
        Delivery::Detached,
        TurnOrigin::Queued {
            count: 1,
            files_consent: true,
            child_consent,
            child_files_consent: true,
        },
    )
    .await?;
    Ok(execution.files)
}

/// Child の turn は、会話に残るその Child のファイルを全候補が読んでよいことを、起動の前に確かめる
/// (分岐元と、候補が複数の機械にまたがる場合は、候補の準備でも確かめる)。
async fn check_child_history(
    state: &AppState,
    policy: &Option<ClientPolicy>,
    owner: &str,
    origin: &TurnOrigin,
    headers: &HeaderMap,
    body: &ChatCompletionRequest,
    (config, names, combo): (
        &kotoyose_domain::ConfigV2,
        &[String],
        Option<&super::chat_combo::ComboRun>,
    ),
) -> Result<(), AppError> {
    use super::chat_files;
    let target = chat_files::single_machine(config, names);
    let Some(child) = target.as_deref().and_then(crate::files::child_of) else {
        return Ok(());
    };
    let conversation = super::chat_context::configured_conversation(
        headers,
        config,
        names.first().map(String::as_str),
    );
    let Some(conversation) = conversation.filter(|_| policy.is_none()) else {
        return Ok(());
    };
    chat_files::check_history(
        state,
        owner,
        child,
        chat_files::connections(config, names, combo)?,
        chat_files::consent(origin, body, true),
        &[&conversation],
    )
    .await
}

/// 本文の `files` を確かめ、本文の最後の user メッセージへブロックを足す。
/// キューから送る本文には、積んだ時点でブロックが入っているので足さない。
async fn attach(
    state: &AppState,
    policy: &Option<ClientPolicy>,
    owner: &str,
    origin: &TurnOrigin,
    body: &mut ChatCompletionRequest,
    (config, names, combo): (
        &kotoyose_domain::ConfigV2,
        &[String],
        Option<&super::chat_combo::ComboRun>,
    ),
) -> Result<Vec<super::chat_files::Attached>, AppError> {
    use super::chat_files;
    let requested = body.files.take();
    if policy.is_some() || owner != crate::ADMIN_OWNER {
        return Ok(Vec::new());
    }
    let ids = chat_files::parse_ids(requested)?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let queued = matches!(origin, TurnOrigin::Queued { .. });
    if !queued && ids.len() > chat_files::MAX_ATTACHED {
        return Err(chat_files::FileProblem::TooMany.into());
    }
    let on_child = chat_files::single_machine(config, names)
        .is_some_and(|machine| crate::files::child_of(&machine).is_some());
    let consent = chat_files::consent(origin, body, on_child);
    // まとめ送りは、ファイルを持つ項目のすべてに同意があるときだけ、同意を使う (後の項目の同意で渡さない)。
    let unshared = match origin {
        TurnOrigin::Queued {
            child_files_consent,
            ..
        } if on_child => !child_files_consent,
        TurnOrigin::Queued { files_consent, .. } => !files_consent,
        _ => false,
    };
    let files = chat_files::check(
        state,
        config,
        names,
        combo,
        owner,
        consent && !unshared,
        &ids,
    )
    .await
    .map_err(|error| {
        let needed = chat_files::FileProblem::Refused(kotoyose_domain::FileRefusal::ConsentNeeded);
        if unshared && consent && error.detail == needed.message() {
            chat_files::FileProblem::QueuedWithoutConsent.into()
        } else {
            error
        }
    })?;
    if !queued {
        chat_files::prepend(&mut body.messages, &files);
    }
    Ok(files)
}
/// 承認 API が受け取る回答の種類。`answer` は質問への回答で、内部では 1 回限りの許可として扱う。
#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum DecisionKind {
    AllowOnce,
    AllowForSession,
    RejectOnce,
    Answer,
}

/// `auto` の承認プリセットは、provider 自身の自動モードを持つ driver でだけ動く。
fn reject_unsupported_auto(
    state: &AppState,
    config: &kotoyose_domain::ConfigV2,
    names: &[String],
) -> Result<(), AppError> {
    use kotoyose_domain::approval::{AutoMode, PresetId};
    for name in names {
        let Some(alias) = config.aliases.get(name) else {
            continue;
        };
        if alias.approval_preset != Some(PresetId::Auto) {
            continue;
        }
        let Some(connection) = config.connections.get(&alias.connection) else {
            continue;
        };
        let discovered = state.model_listing.agents.auto_mode(&alias.connection);
        if AutoMode::of(connection.driver, discovered) == AutoMode::Unsupported {
            return Err(AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "the auto approval preset is not supported by this model's driver",
            ));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct DecisionBody {
    decision: DecisionKind,
    /// 質問ごとの回答 (質問 id → 選んだ選択肢または入力文)。`decision: "answer"` のとき必須。
    #[serde(default)]
    answers: Option<kotoyose_domain::QuestionAnswers>,
}

/// 本文を内部の回答へ変換する。質問を伴う要求には回答の検証を課し、通常の承認には `answer` を許さない。
fn to_answer(state: &AppState, id: &str, body: &DecisionBody) -> Result<ApprovalAnswer, AppError> {
    let invalid = |message: String| AppError::new(StatusCode::UNPROCESSABLE_ENTITY, message);
    let questions = state.approvals.questions(id);
    match (body.decision, questions) {
        (DecisionKind::RejectOnce, _) => Ok(ApprovalDecision::RejectOnce.into()),
        (DecisionKind::Answer, Some(questions)) => {
            let answers = body
                .answers
                .clone()
                .ok_or_else(|| invalid("answers are required for a question".into()))?;
            kotoyose_domain::validate_answers(&questions, &answers).map_err(invalid)?;
            Ok(ApprovalAnswer {
                decision: ApprovalDecision::AllowOnce,
                answers: Some(answers),
            })
        }
        (DecisionKind::Answer, None) => Err(invalid("this request does not take answers".into())),
        (_, Some(_)) => Err(invalid(
            "a question must be answered with decision \"answer\" or declined".into(),
        )),
        (DecisionKind::AllowOnce, None) => Ok(ApprovalDecision::AllowOnce.into()),
        (DecisionKind::AllowForSession, None) => Ok(ApprovalDecision::AllowForSession.into()),
    }
}
pub async fn client_approval(
    principal: ApiKeyPrincipal,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<DecisionBody>,
) -> Result<Json<Value>, AppError> {
    // セッション許可は Console (admin) 専用。API 経路の承認は 1 回限りに保つ。
    if body.decision == DecisionKind::AllowForSession {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "allow_for_session is not available for API keys",
        ));
    }
    let answer = to_answer(&state, &id, &body)?;
    decide(&state, &principal.key.name, &id, answer)
}
pub async fn admin_approval(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    parts: Parts,
    Json(body): Json<DecisionBody>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    // 旧 alias の turn はセッション許可の対象外。分類単位の許可を持たない。
    let answer = to_answer(&state, &id, &body)?;
    if body.decision == DecisionKind::AllowForSession && !state.approvals.allows_session_grant(&id)
    {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "allow_for_session is not available for this alias",
        ));
    }
    let owner = state
        .approval_owners
        .lock()
        .expect("approval owners")
        .get(&id)
        .cloned()
        .unwrap_or_else(|| crate::ADMIN_OWNER.into());
    if body.decision == DecisionKind::AllowForSession {
        remember_session_grant(&state, &owner, &id).await?;
    }
    decide(&state, &owner, &id, answer)
}
/// 許可する分類を、要求を持つ実行中ターンの会話へ保存する。保存先は要求 ID から引いた会話だけで、
/// 実行中のターンが見つからない要求 (接続連動の実行など) はそのターンの間だけの許可になる。
async fn remember_session_grant(state: &AppState, owner: &str, id: &str) -> Result<(), AppError> {
    let Some(turn) = state.turns.awaiting_approval(owner, id) else {
        return Ok(());
    };
    let class = ToolClass::of_kind(&turn.tool_kind);
    state
        .sessions
        .add_approval_grant(&turn.conversation_key, class.name())
        .await?;
    Ok(())
}
fn decide(
    state: &AppState,
    owner: &str,
    id: &str,
    answer: ApprovalAnswer,
) -> Result<Json<Value>, AppError> {
    if state.approvals.decide(owner, id, answer) {
        state
            .approval_owners
            .lock()
            .expect("approval owners")
            .remove(id);
        Ok(Json(json!({"status":"resolved"})))
    } else {
        Err(AppError::new(StatusCode::NOT_FOUND, "approval not found"))
    }
}
