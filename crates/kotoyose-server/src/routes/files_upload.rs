//! 添付ファイルの分割 upload の API (`/admin/files`)。処理は `crate::files` にあり、ここは入出力だけ。
use super::{chat_candidates::candidates, chat_combo, chat_files, folders::known_place};
use crate::{
    ADMIN_OWNER,
    auth::RequireAdmin,
    error::AppError,
    files::{CHUNK_BYTES, UploadError},
    state::AppState,
};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use kotoyose_domain::{ConfigV2, Machine};
use kotoyose_storage::HOST_MACHINE;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{future::Future, sync::Arc};

#[derive(Deserialize)]
pub struct CreateBody {
    name: String,
    size: u64,
    /// ファイルを置く機械を決める Place の名前。`alias` とどちらか 1 つだけ。
    place: Option<String>,
    /// ファイルを置く機械を決める alias。その alias が動く機械を Host が選ぶ。
    alias: Option<String>,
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
    if target != HOST_MACHINE {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Attaching files for a Child is not supported yet. Choose a place on the Host.",
        )
        .into());
    }
    detached(async move {
        let _work = work;
        let started = state
            .files
            .begin(&state.sessions, ADMIN_OWNER, &body.name, body.size)
            .await?;
        Ok(Json(json!({
            "id": started.id,
            "name": started.name,
            "chunk_bytes": CHUNK_BYTES,
            "received": 0,
            "machine": target,
        })))
    })
    .await
}

pub async fn chunk(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<ChunkQuery>,
    body: Bytes,
) -> Result<Json<Value>, UploadError> {
    let work = state.work.enter().map_err(|draining| draining.http())?;
    if body.len() > CHUNK_BYTES {
        return Err(AppError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "A chunk can be at most 4 MiB.",
        )
        .into());
    }
    detached(async move {
        let _work = work;
        let received = state
            .files
            .append(&state.sessions, ADMIN_OWNER, &id, query.offset, body)
            .await?;
        Ok(Json(json!({ "received": received })))
    })
    .await
}

pub async fn complete(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, UploadError> {
    let work = state.work.enter().map_err(|draining| draining.http())?;
    detached(async move {
        let _work = work;
        let (sha256, file_state) = state
            .files
            .complete(&state.sessions, ADMIN_OWNER, &id)
            .await?;
        Ok(Json(json!({ "sha256": sha256, "state": file_state })))
    })
    .await
}

pub async fn status(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, UploadError> {
    let (file, received) = state
        .files
        .status(&state.sessions, ADMIN_OWNER, &id)
        .await?;
    Ok(Json(json!({
        "id": file.id,
        "name": file.name,
        "size": file.size,
        "state": file.state,
        "received": received,
        // Child への送り出しの進み。Host 宛てには無い。
        "delivery": Value::Null,
    })))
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
