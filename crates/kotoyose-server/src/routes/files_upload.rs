//! 添付ファイルの分割 upload の API (`/admin/files`)。処理は `crate::files` にあり、ここは入出力だけ。
use super::{chat_candidates::candidates, chat_combo, chat_files, folders::known_place};
use crate::{
    ADMIN_OWNER,
    auth::RequireAdmin,
    error::AppError,
    files::{CHUNK_BYTES, Declared, UploadError, child_of, refusal},
    state::AppState,
};
use axum::{
    Json,
    body::{Body, Bytes, HttpBody},
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use http_body_util::{BodyExt, LengthLimitError, Limited};
use kotoyose_domain::{ConfigV2, Machine};
use kotoyose_protocol::{file_adopt, file_transfer::MAX_FILE_BYTES};
use kotoyose_storage::{FileState, HOST_MACHINE};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{future::Future, sync::Arc, time::Duration};

/// 少し超えた本文までは読み切り、JSON の 413 を返せるようにする。
const CHUNK_BODY_LIMIT: usize = CHUNK_BYTES + 64 * 1024;

#[derive(Deserialize)]
pub struct CreateBody {
    name: String,
    size: u64,
    /// ファイルを置く機械を決める Place の名前。`alias` とどちらか 1 つだけ。
    place: Option<String>,
    /// ファイルを置く機械を決める alias。その alias が動く機械を Host が選ぶ。
    alias: Option<String>,
    /// デスクトップアプリから直接渡したい。できるかは応答の `direct` で返す。
    #[serde(default)]
    direct: bool,
}

#[derive(Deserialize)]
pub struct ChunkQuery {
    offset: u64,
}

impl IntoResponse for UploadError {
    fn into_response(self) -> Response {
        match self {
            Self::App(error) => error.into_response(),
            Self::Position { detail, received } => (
                StatusCode::CONFLICT,
                Json(json!({ "detail": detail, "received": received })),
            )
                .into_response(),
        }
    }
}

/// 接続が切れても、行と実体の書き換えは最後まで行う。
async fn detached<T: Send + 'static>(
    work: impl Future<Output = Result<T, UploadError>> + Send + 'static,
) -> Result<T, UploadError> {
    tokio::spawn(work)
        .await
        .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "file task failed"))?
}

/// alias が動く機械。combo は候補を展開して調べ、複数の機械にまたがれば断る。
fn alias_machine(mut config: ConfigV2, alias: &str) -> Result<String, AppError> {
    let names = match chat_combo::expand(&mut config, alias)? {
        Some(run) => run.names(),
        None => candidates(&config, alias)?,
    };
    chat_files::single_machine(&config, &names)
        .ok_or_else(|| chat_files::FileProblem::MixedMachines.into())
}

pub async fn create(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Json(body): Json<CreateBody>,
) -> Result<Json<Value>, UploadError> {
    let work = state.work.enter().map_err(|draining| draining.http())?;
    if body.name.is_empty() {
        return Err(AppError::new(StatusCode::UNPROCESSABLE_ENTITY, "name is required").into());
    }
    let target = {
        let config = state.config.read().await;
        match (&body.place, &body.alias) {
            (Some(place), None) => match &known_place(&config, place)?.on {
                Machine::Child(child) => format!("child:{child}"),
                _ => HOST_MACHINE.to_owned(),
            },
            (None, Some(alias)) => alias_machine(config.clone(), alias)?,
            _ => {
                return Err(AppError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Send either place or alias.",
                )
                .into());
            }
        }
    };
    // Child 宛ては、相手の身元をここで行に残す。以後は同じ相手にだけ送り、使わせる。
    let mut identity = String::new();
    // 直接渡しを頼める接続。
    let mut adopting = None;
    if let Some(child) = child_of(&target) {
        let link = state.child_hub.child_link(child);
        if let Some(detail) = refusal(link.as_ref(), child) {
            return Err(AppError::new(StatusCode::UNPROCESSABLE_ENTITY, detail).into());
        }
        if let Some(link) = link {
            identity = link.identity.clone();
            adopting = (body.direct && link.has(file_adopt::FEATURE)).then_some(link);
        }
        if body.size > MAX_FILE_BYTES {
            return Err(AppError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "This file is larger than the limit of {MAX_FILE_BYTES} bytes a Child can receive."
                ),
            )
            .into());
        }
    }
    detached(async move {
        let _work = work;
        let mut started = None;
        if let Some(link) = &adopting {
            started = state
                .files
                .begin_direct(&state.sessions, ADMIN_OWNER, &body.name, body.size, link)
                .await?;
        }
        // 直接渡しを使えなければ、そのまま chunk を受ける。
        let direct = started.is_some();
        let started = match started {
            Some(started) => started,
            None => {
                state
                    .files
                    .begin(
                        &state.sessions,
                        ADMIN_OWNER,
                        &body.name,
                        body.size,
                        (&target, &identity),
                    )
                    .await?
            }
        };
        Ok(Json(json!({
            "id": started.id,
            "name": started.name,
            "chunk_bytes": CHUNK_BYTES,
            "received": 0,
            "machine": target,
            "direct": direct,
        })))
    })
    .await
}

/// chunk の本文を読む。大きすぎるものは 413、`stall` の間何も届かなければ 408。
async fn read_chunk(body: Body, stall: Duration) -> Result<Bytes, AppError> {
    let too_large = || {
        AppError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "A chunk can be at most 4 MiB.",
        )
    };
    let mut body = Limited::new(body, CHUNK_BODY_LIMIT);
    let mut bytes = Vec::with_capacity(
        usize::try_from(body.size_hint().lower())
            .unwrap_or(0)
            .min(CHUNK_BYTES),
    );
    loop {
        let frame = tokio::time::timeout(stall, body.frame())
            .await
            .map_err(|_| {
                AppError::new(StatusCode::REQUEST_TIMEOUT, "The chunk stopped arriving.")
            })?;
        match frame {
            None => break,
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    bytes.extend_from_slice(&data);
                }
            }
            Some(Err(error)) if error.is::<LengthLimitError>() => return Err(too_large()),
            Some(Err(_)) => {
                return Err(AppError::new(
                    StatusCode::BAD_REQUEST,
                    "Failed to read the chunk.",
                ));
            }
        }
    }
    if bytes.len() > CHUNK_BYTES {
        return Err(too_large());
    }
    Ok(bytes.into())
}

pub async fn chunk(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<ChunkQuery>,
    body: Body,
) -> Result<Json<Value>, UploadError> {
    // 同時数の枠は本文を読む前に取る。読んでいる途中で切れれば、枠もここで外れる。
    let slot = state.files.reserve(ADMIN_OWNER, &id);
    // 断る場合も、応答が届くように本文は読み切る。
    let body = read_chunk(body, state.files.limits.stall).await?;
    // 本文を読んでいる間は、再起動の drain を待たせない。
    let work = state.work.enter().map_err(|draining| draining.http())?;
    let slot = slot?;
    detached(async move {
        let _work = work;
        let received = state
            .files
            .append(&state.sessions, ADMIN_OWNER, &id, slot, query.offset, body)
            .await?;
        Ok(Json(json!({ "received": received })))
    })
    .await
}

pub async fn complete(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, UploadError> {
    let work = state.work.enter().map_err(|draining| draining.http())?;
    // 本文は直接渡しの行だけが読む。
    let declared = serde_json::from_slice::<Declared>(&body).ok();
    detached(async move {
        let _work = work;
        let _starting = state.files.starting(&id);
        let direct = state
            .files
            .direct_row(&state.sessions, ADMIN_OWNER, &id)
            .await?;
        let (sha256, file_state, first) = match direct {
            Some(row) => {
                state
                    .files
                    .complete_direct(&state.sessions, &row, declared)
                    .await?
            }
            None => {
                state
                    .files
                    .complete(&state.sessions, ADMIN_OWNER, &id)
                    .await?
            }
        };
        if first
            && file_state == FileState::Delivering
            && let Some(row) = state.sessions.get_file(ADMIN_OWNER, &id).await?
        {
            state.files.deliver(state.sessions.clone(), row).await;
        }
        Ok(Json(json!({ "sha256": sha256, "state": file_state })))
    })
    .await
}

pub async fn status(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, UploadError> {
    let (mut file, received) = state
        .files
        .status(&state.sessions, ADMIN_OWNER, &id)
        .await?;
    state.files.fail_orphan(&state.sessions, &mut file).await;
    Ok(Json(json!({
        "id": file.id,
        "name": file.name,
        "size": file.size,
        "state": file.state,
        "received": received,
        // Child への送り出しの進み。Host 宛てには無い。
        "delivery": state.files.delivery(&file),
    })))
}

/// `failed` になった Child への送り出しを、最初からやり直す。
pub async fn deliver(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<Value>), UploadError> {
    let work = state.work.enter().map_err(|draining| draining.http())?;
    detached(async move {
        let _work = work;
        let file_state = state
            .files
            .redeliver(state.sessions.clone(), ADMIN_OWNER, &id)
            .await?;
        Ok((StatusCode::ACCEPTED, Json(json!({ "state": file_state }))))
    })
    .await
}

pub async fn remove(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<StatusCode, UploadError> {
    detached(async move {
        state
            .files
            .delete(&state.sessions, ADMIN_OWNER, &id)
            .await?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[cfg(test)]
#[path = "files_child_tests.rs"]
mod child_tests;
