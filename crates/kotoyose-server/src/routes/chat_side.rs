//! サイドチャット (`/admin/chat/side/{key}`)。元の会話を止めずに、その文脈を引き継いだ別の会話で脇の質問に答える。
//!
//! 元の会話 1 つに、生きているサイドチャットは 1 本。使える道具は読み取り系と Web 検索だけで、作業フォルダと場所は元の会話に固定する。
//! モデル・effort・接続は元の会話の値で始め、選び直せる。質問と返答は元の会話に入らない。
mod context;
mod model;
mod reference;
mod turn;

use super::{
    chat_headers::{Delivery, EventFrames},
    chat_turn::{StartFailure, TurnOrigin},
    handoff,
    turns::{Launched, busy},
};
use crate::{ADMIN_OWNER, auth::RequireAdmin, error::AppError, state::AppState};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use context::Session;
pub(super) use context::input;
use kotoyose_domain::{ConfigV2, Connection, Driver, Placement, SourceRun};
use kotoyose_protocol::ChatCompletionRequest;
use kotoyose_storage::{InteractionRecord, StorageError, meta};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};
use turn::{Pinned, PinnedRun, REQUEST_ID};
pub(crate) use turn::{SideTurn, TURN_ORIGIN, deny_all};

const MAX_TEXT_BYTES: usize = 32 * 1024;
const MAX_REQUEST_ID_CHARS: usize = 128;
const KEY_HEADER: &str = "x-conversation-key";

/// 元の会話ごとの錠。最初の質問が並行して来ても 2 本作らず、削除の途中に新しく作らせない。
#[derive(Default)]
pub(crate) struct SideLocks(Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>);

impl SideLocks {
    pub(crate) async fn lock(&self, parent: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.0.lock().expect("side locks");
            locks.retain(|_, lock| lock.strong_count() > 0);
            locks
                .get(parent)
                .and_then(Weak::upgrade)
                .unwrap_or_else(|| {
                    let lock = Arc::default();
                    locks.insert(parent.to_owned(), Arc::downgrade(&lock));
                    lock
                })
        };
        lock.lock_owned().await
    }
}

/// サイドチャットを使えない理由。`code` は画面が出し分けるためのもの。
struct Refusal {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl Refusal {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    fn invalid(message: &'static str) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_invalid_request",
            message,
        )
    }

    fn view(&self) -> Value {
        json!({"code": self.code, "message": self.message})
    }
}

enum Failure {
    Refused(Refusal),
    Error(AppError),
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<AppError> for Failure {
    fn from(error: AppError) -> Self {
        Self::Error(error)
    }
}

impl From<StorageError> for Failure {
    fn from(error: StorageError) -> Self {
        Self::Error(error.into())
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        match self {
            Self::Refused(refusal) => {
                (refusal.status, Json(json!({"error": refusal.view()}))).into_response()
            }
            Self::Error(error) => error.into_response(),
        }
    }
}

/// 元の会話と、いまのサイドチャット。
struct Side {
    parent: String,
    parent_rows: Vec<InteractionRecord>,
    key: Option<String>,
    rows: Vec<InteractionRecord>,
}

async fn history(state: &AppState, key: &str) -> Result<Vec<InteractionRecord>, StorageError> {
    state
        .sessions
        .session_history(key, None, None, &[Some(ADMIN_OWNER)])
        .await
}

async fn load(state: &AppState, parent: &str) -> Result<Side, Failure> {
    if parent.trim().is_empty() {
        return Err(Refusal::invalid("conversation key must not be empty").into());
    }
    if state.sessions.side_parent(parent).await?.is_some() {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "side_of_side",
            "a side chat cannot have its own side chat",
        )
        .into());
    }
    let parent_rows = history(state, parent).await?;
    if parent_rows.is_empty() {
        return Err(Refusal::new(
            StatusCode::NOT_FOUND,
            "side_parent_not_found",
            "there is no conversation to ask about",
        )
        .into());
    }
    let key = state
        .sessions
        .side_chat_keys(parent, ADMIN_OWNER)
        .await?
        .into_iter()
        .next();
    let rows = match &key {
        Some(key) => history(state, key).await?,
        None => Vec::new(),
    };
    Ok(Side {
        parent: parent.to_owned(),
        parent_rows,
        key,
        rows,
    })
}

/// 元の会話がいま使っている実行先。行に記録が無く、設定からも引けないときは None。
async fn parent_run(
    state: &AppState,
    config: &ConfigV2,
    rows: &[InteractionRecord],
) -> Result<Option<PinnedRun>, AppError> {
    let Some(mut row) = rows
        .iter()
        .rev()
        .find(|row| row.metadata.get("rewind_target").is_some())
        .or_else(|| rows.last())
        .cloned()
    else {
        return Ok(None);
    };
    handoff::fill_run_target(state, &mut row).await?;
    let metadata = &row.metadata;
    let target = &metadata["rewind_target"];
    let settings = &metadata[meta::TURN_SETTINGS];
    // combo を指す alias は接続を持たない。
    let configured = config
        .aliases
        .get(&row.model)
        .filter(|alias| !alias.connection.is_empty());
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let connection = text(&metadata["run_target"]["connection"])
        .or_else(|| text(&metadata["run_connection"]["connection"]))
        .or_else(|| configured.map(|alias| alias.connection.clone()));
    let model = text(&target["model"]).or_else(|| configured.map(|alias| alias.model.clone()));
    let effort = if target.get("effort").is_some() {
        text(&target["effort"])
    } else {
        text(&settings["reasoning_effort"])
            .or_else(|| text(&settings["selection"]["effort"]))
            .or_else(|| configured.and_then(|alias| alias.reasoning_effort.clone()))
    };
    let cwd = if target.is_object() {
        text(&target["cwd"])
    } else {
        text(&settings["cwd"]).or_else(|| configured.and_then(|alias| alias.cwd.clone()))
    };
    // Child で動いた会話を Host で動かさないよう、場所が分からなければ固定しない。
    let place = if row
        .source
        .as_deref()
        .is_some_and(|source| source.starts_with("child:"))
    {
        row.source
            .clone()
            .and_then(|source| serde_json::from_value(json!(source)).ok())
    } else {
        serde_json::from_value::<Placement>(target["place"].clone())
            .ok()
            .or_else(|| configured.map(|alias| alias.place.clone()))
            .or_else(|| {
                let place = settings["selection"]["place"].as_str()?;
                config.places.get(place).map(|place| place.placement())
            })
    };
    Ok(match (connection, model, place) {
        (Some(connection), Some(model), Some(place)) => Some(PinnedRun {
            alias: row.model,
            connection,
            model,
            effort,
            cwd,
            place,
        }),
        _ => None,
    })
}

/// 次の質問が使う指定。サイドチャットがあれば固定済みの値、無ければいまの元の会話から決める。
async fn pin(state: &AppState, config: &ConfigV2, side: &Side) -> Result<Pinned, Failure> {
    let not_ready = || {
        Refusal::new(
            StatusCode::CONFLICT,
            "side_parent_not_ready",
            "where the conversation runs is not recorded yet; try again after it starts",
        )
    };
    if let Some(row) = side.rows.last() {
        let mut pinned = Pinned::from_row(row).ok_or_else(not_ready)?;
        let since = Since::of(state, side, pinned.cut);
        pinned.reference_row = pinned.reference_row.max(since.last_row());
        return Ok(pinned);
    }
    let run = parent_run(state, config, &side.parent_rows)
        .await?
        .ok_or_else(not_ready)?;
    let cut = side
        .parent_rows
        .iter()
        .rev()
        .find(|row| row.status == "completed")
        .map(|row| row.id);
    // 引き継ぎで始めた会話は、自分の turn が完了していなくても履歴を持つ。
    let carried = state
        .sessions
        .handoff(&side.parent, ADMIN_OWNER)
        .await?
        .is_some_and(|record| record.turns_total > 0);
    Ok(Pinned {
        run,
        fork: cut.is_some() || carried,
        cut,
        reference: None,
        reference_row: Since::of(state, side, cut).last_row(),
        seen: None,
    })
}

/// 元の会話の、ある行より後の様子。
struct Since<'a> {
    finished: Vec<&'a InteractionRecord>,
    running: Option<(Arc<crate::turns::LiveTurn>, &'a InteractionRecord)>,
}

impl<'a> Since<'a> {
    fn of(state: &AppState, side: &'a Side, after: Option<i64>) -> Self {
        let live = state.turns.live_conversation(ADMIN_OWNER, &side.parent);
        let running = live.and_then(|turn| {
            side.parent_rows
                .iter()
                .find(|row| row.id == turn.meta.interaction_id)
                .map(|row| (turn, row))
        });
        let finished = side
            .parent_rows
            .iter()
            .filter(|row| after.is_none_or(|after| row.id > after))
            .filter(|row| running.as_ref().is_none_or(|(_, live)| live.id != row.id))
            .filter(|row| row.response.as_deref().is_some_and(|text| !text.is_empty()))
            .collect();
        Self { finished, running }
    }

    fn last_row(&self) -> Option<i64> {
        let finished = self.finished.last().map(|row| row.id);
        finished.max(self.running.as_ref().map(|(_, row)| row.id))
    }

    async fn text(&self, state: &AppState) -> Result<Option<String>, AppError> {
        if self.finished.is_empty() && self.running.is_none() {
            return Ok(None);
        }
        let secrets = super::admin_provider_auth::stored_secret_values(state).await?;
        let mut parts: Vec<_> = reference::finished(&self.finished, &secrets)
            .into_iter()
            .collect();
        if let Some((turn, row)) = &self.running {
            parts.push(reference::build(&row.prompt, &turn.published(), &secrets));
        }
        Ok(Some(parts.join("\n\n")))
    }
}

/// この質問に添える、元の会話の様子を決める。再開するセッションには、まだ伝えていない分だけを渡す。
/// 戻り値は、前の質問から変わったか。
async fn refresh(
    state: &AppState,
    side: &Side,
    pinned: &mut Pinned,
    session: &Session,
    driver: Driver,
) -> Result<bool, AppError> {
    let known = side
        .rows
        .iter()
        .rev()
        .find(|row| row.status == "completed")
        .and_then(Pinned::from_row)
        .filter(|_| matches!(session, Session::Resume { .. }) && driver != Driver::Openai);
    let seen = known.as_ref().and_then(|known| known.seen).max(pinned.cut);
    let since = Since::of(state, side, seen);
    pinned.reference = since.text(state).await?;
    pinned.seen = seen.max(since.finished.last().map(|row| row.id));
    Ok(match known {
        // 進んでいない turn の様子は、もう一度渡さない。
        Some(known) => known.reference != pinned.reference,
        None => true,
    })
}

/// 道具を確実に絞れる実行先か。
fn usable<'a>(config: &'a ConfigV2, run: &PinnedRun) -> Result<&'a Connection, Failure> {
    let connection = config.connections.get(&run.connection).ok_or_else(|| {
        Refusal::new(
            StatusCode::CONFLICT,
            "side_connection_missing",
            "the connection this conversation used is no longer configured",
        )
    })?;
    if matches!(run.place, Placement::Child(_)) || matches!(connection.on, Placement::Child(_)) {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "side_unsupported_child",
            "side chat is not available for conversations that run on a Child",
        )
        .into());
    }
    if !matches!(connection.driver, Driver::Claude | Driver::Openai) {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "side_unsupported_driver",
            "side chat needs a claude or openai model; this agent cannot be limited to reading",
        )
        .into());
    }
    Ok(connection)
}

/// 行に残す接続の記録。
fn run_connection(name: &str, connection: &Connection) -> Value {
    json!({
        "connection": name,
        "provider": SourceRun::of(connection).provider,
        "data_policy": connection.data_policy,
    })
}

/// 質問と一緒に接続へ渡る行の全部: 元の会話の分 (分岐点と参考情報まで) と、サイドチャットの往復。
async fn shared_rows(
    state: &AppState,
    config: &ConfigV2,
    side: &Side,
    pinned: &Pinned,
) -> Result<Vec<InteractionRecord>, Failure> {
    let mut shared = Vec::new();
    // 分岐も参考情報も無ければ、元の会話から渡る内容は無い。
    if pinned.fork || pinned.reference_row.is_some() {
        // 分岐点も参考情報の行も無い引き継ぎの会話は、全部の行で判定する。
        let last = pinned.cut.max(pinned.reference_row);
        let rows: Vec<_> = side
            .parent_rows
            .iter()
            .filter(|row| last.is_none_or(|last| row.id <= last))
            .cloned()
            .collect();
        if !rows.is_empty() {
            shared = handoff::chain_from(state, &side.parent, rows).await?.rows;
        }
    }
    shared.extend(side.rows.iter().cloned().map(|mut row| {
        // 前の版の行には接続の記録が無い。固定していた接続が受け取った行として扱う。
        if row.metadata.get("run_connection").is_none()
            && let Some(name) = row.metadata["side_run"]["connection"].as_str()
            && let Some(connection) = config.connections.get(name)
        {
            row.metadata["run_connection"] = run_connection(name, connection);
        }
        row
    }));
    Ok(shared)
}

/// 渡る行を、選んだ接続へ承諾なしで渡せるか。
fn consent(config: &ConfigV2, pinned: &Pinned, rows: &[InteractionRecord]) -> Result<(), Failure> {
    let mut config = config.clone();
    pinned.install(&mut config);
    if let Some(block) = handoff::blocked(&config, &pinned.run.alias, rows, false) {
        return Err(Refusal::new(
            StatusCode::FORBIDDEN,
            "side_consent_required",
            format!(
                "sharing this conversation with its model needs your consent, which side chat does not ask for: {}",
                block.reason
            ),
        )
        .into());
    }
    Ok(())
}

/// `pinned` で質問できるか。渡る行を返す。
async fn check(
    state: &AppState,
    config: &ConfigV2,
    side: &Side,
    pinned: &Pinned,
) -> Result<Vec<InteractionRecord>, Failure> {
    usable(config, &pinned.run)?;
    let rows = shared_rows(state, config, side, pinned).await?;
    consent(config, pinned, &rows)?;
    Ok(rows)
}

/// 元の会話のいまの指定。サイドチャットが無ければ、次の質問の指定と同じ。
async fn main_run(
    state: &AppState,
    config: &ConfigV2,
    side: &Side,
    pinned: &Pinned,
) -> Result<Option<PinnedRun>, AppError> {
    if side.rows.is_empty() {
        return Ok(Some(pinned.run.clone()));
    }
    parent_run(state, config, &side.parent_rows).await
}

fn turn_view(row: &InteractionRecord) -> Value {
    json!({
        "interaction_id": row.id,
        "request_id": row.metadata[REQUEST_ID],
        "question": row.prompt,
        "response": row.response,
        "status": row.status,
        "error": row.error_message,
        "received_at": row.received_at,
        "completed_at": row.completed_at,
    })
}

/// 対応の可否と理由、いまのサイドチャット。
pub(crate) async fn get(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(parent): Path<String>,
) -> Response {
    match status(&state, &parent).await {
        Ok(view) => Json(view).into_response(),
        Err(failure) => failure.into_response(),
    }
}

async fn status(state: &Arc<AppState>, parent: &str) -> Result<Value, Failure> {
    let mut view = json!({
        "conversation_key": parent,
        "supported": false,
        "reason": null,
        "side_conversation_key": null,
        "turn_id": null,
        "turns": [],
        "model": null,
    });
    let side = match load(state, parent).await {
        Ok(side) => side,
        Err(Failure::Refused(refusal)) => {
            view["reason"] = refusal.view();
            return Ok(view);
        }
        Err(error) => return Err(error),
    };
    if let Some(key) = &side.key {
        view["side_conversation_key"] = json!(key);
        view["turns"] = side.rows.iter().map(turn_view).collect();
        if let Some(turn) = state.turns.live_conversation(ADMIN_OWNER, key) {
            view["turn_id"] = json!(turn.turn_id);
        }
    }
    let config = state.config.read().await.clone();
    let supported = async {
        let pinned = pin(state, &config, &side).await?;
        let rows = check(state, &config, &side, &pinned).await?;
        let main = main_run(state, &config, &side, &pinned).await?;
        let api_models = crate::model_listing::cached_api_models(state).await;
        let mut pins = vec![&pinned.run];
        pins.extend(&main);
        let targets = model::targets(&config, &api_models, &pins, &rows);
        Ok(model::view(&config, &targets, &pinned.run, main.as_ref()))
    }
    .await;
    match supported {
        Ok(models) => {
            view["supported"] = json!(true);
            view["model"] = models;
        }
        Err(Failure::Refused(refusal)) => view["reason"] = refusal.view(),
        Err(error) => return Err(error),
    }
    Ok(view)
}

struct Ask {
    text: String,
    request_id: String,
    choice: Option<model::Choice>,
    web: bool,
}

/// 質問の本文。モデル・effort・接続の選択 (`selection`) と Web 検索の許可 (`web_search`) のほかは読まない。作業フォルダ・場所・道具は元のまま。
fn parse(body: &Value) -> Result<Ask, Refusal> {
    if body.get("files").is_some_and(|files| {
        !files.is_null() && files.as_array().is_none_or(|files| !files.is_empty())
    }) {
        return Err(Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_files_unsupported",
            "side chat does not take attached files",
        ));
    }
    let text = body["text"]
        .as_str()
        .filter(|text| !text.trim().is_empty() && text.len() <= MAX_TEXT_BYTES)
        .ok_or_else(|| Refusal::invalid("text must be 1 to 32768 bytes"))?;
    let request_id = body["request_id"]
        .as_str()
        .filter(|id| !id.trim().is_empty() && id.chars().count() <= MAX_REQUEST_ID_CHARS)
        .ok_or_else(|| Refusal::invalid("request_id must be 1 to 128 characters"))?;
    Ok(Ask {
        text: text.to_owned(),
        request_id: request_id.to_owned(),
        choice: model::Choice::parse(body)?,
        web: body["web_search"] == true,
    })
}

/// 質問を送る。応答は `/admin/chat/completions` の detached と同じ SSE で、会話キーは `x-conversation-key`。
pub(crate) async fn post(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(parent): Path<String>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    let ask = match parse(&body) {
        Ok(ask) => ask,
        Err(refusal) => return Ok(Failure::from(refusal).into_response()),
    };
    // HTTP が切れても、起動と記録は最後まで続ける。
    let started =
        tokio::spawn(async move { start(state, &parent, ask, parts.headers).await }).await;
    let started = started.map_err(|error| {
        tracing::error!(%error, "side turn setup failed");
        AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "turn setup failed")
    })?;
    Ok(started.unwrap_or_else(IntoResponse::into_response))
}

fn respond(launched: Launched, key: &str, headers: &HeaderMap) -> Result<Response, AppError> {
    let mut response = launched.into_response(EventFrames::from_headers(headers));
    let key = HeaderValue::from_str(key).map_err(|_| {
        AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "invalid conversation key",
        )
    })?;
    response.headers_mut().insert(KEY_HEADER, key);
    Ok(response)
}

async fn start(
    state: Arc<AppState>,
    parent: &str,
    ask: Ask,
    mut headers: HeaderMap,
) -> Result<Response, Failure> {
    // 会話が作られる (行が残る) まで持つ。
    let _guard = state.side_locks.lock(parent).await;
    let side = load(&state, parent).await?;
    if let Some(key) = &side.key {
        if let Some(row) = side
            .rows
            .iter()
            .find(|row| row.metadata[REQUEST_ID] == ask.request_id)
        {
            // 送り直しは、残っている turn の購読へつなぎ直す。
            let turn = state
                .turns
                .by_interaction(ADMIN_OWNER, row.id)
                .ok_or_else(|| {
                    Refusal::new(
                        StatusCode::CONFLICT,
                        "side_duplicate_request",
                        "this question was already asked",
                    )
                })?;
            return Ok(respond(Launched::resumed(turn), key, &headers)?);
        }
        if state.turns.is_reserved(ADMIN_OWNER, key) {
            return Ok(busy());
        }
    }
    let config = state.config.read().await.clone();
    let base = pin(&state, &config, &side).await?;
    // 新しいサイドチャットは、元の会話の実行先のままで使える場合にだけ始める (選択で使える会話を広げない)。
    if side.rows.is_empty() {
        check(&state, &config, &side, &base).await?;
    } else {
        usable(&config, &base.run)?;
    }
    let main = main_run(&state, &config, &side, &base).await?;
    let rows = shared_rows(&state, &config, &side, &base).await?;
    let run = match &ask.choice {
        Some(choice) => {
            let api_models = crate::model_listing::cached_api_models(&state).await;
            let mut pins = vec![&base.run];
            pins.extend(&main);
            let targets = model::targets(&config, &api_models, &pins, &rows);
            model::resolve(&config, &targets, &base.run, main.as_ref(), choice)?
        }
        None => base.run.clone(),
    };
    let mut pinned = Pinned { run, ..base };
    let connection = usable(&config, &pinned.run)?;
    consent(&config, &pinned, &rows)?;
    let switched = main.is_some_and(|main| {
        main.connection != pinned.run.connection || main.model != pinned.run.model
    });
    let run_connection = run_connection(&pinned.run.connection, connection);
    let key = side
        .key
        .clone()
        .unwrap_or_else(|| format!("side-{}", uuid::Uuid::new_v4()));
    let answered = side.rows.iter().any(|row| row.status == "completed");
    let fork =
        pinned.fork && !answered && state.sessions.handoff(&key, ADMIN_OWNER).await?.is_none();
    // 分岐する質問が何を引き継ぐかは、分岐の記録が決める。
    let session = if fork {
        Session::Start
    } else {
        Session::of(&side.rows, &pinned.run, connection.driver)
    };
    let news = refresh(&state, &side, &mut pinned, &session, connection.driver).await?;
    let mut request = json!({
        "model": pinned.run.alias,
        "stream": true,
        "messages": [{"role": "user", "content": ask.text}],
    });
    // 制限のある接続には作業フォルダを渡さない (承諾は求めない)。
    if connection.data_policy.allows_capabilities() {
        request["cwd"] = json!(pinned.run.cwd);
    }
    if fork {
        request["rewind"] = json!({
            "source_session": parent,
            "through_interaction": pinned.cut,
        });
    }
    let request: ChatCompletionRequest = serde_json::from_value(request)
        .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "invalid side request"))?;
    let response_headers = headers.clone();
    // 承認の窓は出さない。
    headers.remove("x-kotoyose-approvals");
    headers.insert(
        KEY_HEADER,
        HeaderValue::from_str(&key).map_err(|_| {
            AppError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "invalid conversation key",
            )
        })?,
    );
    let origin = TurnOrigin::Side(Arc::new(SideTurn {
        parent: parent.to_owned(),
        request_id: ask.request_id,
        pinned,
        session,
        switched,
        run_connection,
        news,
        web: ask.web,
    }));
    let execution = super::chat::prepare(
        state.clone(),
        None,
        ADMIN_OWNER.into(),
        headers,
        request,
        Delivery::Detached,
        origin,
    )
    .await?;
    match super::chat_execution::start_detached(execution, None).await {
        Ok(launched) => Ok(respond(launched, &key, &response_headers)?),
        Err(StartFailure::Busy) => Ok(busy()),
        Err(StartFailure::Http(error)) => Err(error.into()),
        Err(StartFailure::NothingToDeliver) => {
            Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "nothing to send").into())
        }
    }
}

/// いまのサイドチャットを消す。元の会話には影響しない。無ければ何もしない。
pub(crate) async fn delete(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(parent): Path<String>,
    parts: Parts,
) -> Result<Response, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    // 台帳を消した後の後片付けは、接続が切れても最後まで行う。
    tokio::spawn(async move {
        let _guard = state.side_locks.lock(&parent).await;
        remove(&state, &parent).await
    })
    .await
    .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "delete task failed"))??;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `parent` のサイドチャットを消す。実行中の turn は先に取り消す。呼び出し側が `side_locks` を持つ。
pub(crate) async fn remove(state: &Arc<AppState>, parent: &str) -> Result<(), AppError> {
    for key in state.sessions.side_chat_keys(parent, ADMIN_OWNER).await? {
        if let Some(turn) = state.turns.live_conversation(ADMIN_OWNER, &key) {
            state.turns.cancel(&turn.turn_id);
            // 終端は保存を終えてから公開されるので、この後に消しても行は戻らない。
            turn.wait_terminal().await;
        }
        let _lease = state
            .turns
            .reserve(ADMIN_OWNER, &key)
            .map_err(|_| AppError::new(StatusCode::CONFLICT, "the side chat is still running"))?;
        super::sessions::delete_conversation(state, &key).await?;
    }
    Ok(())
}
