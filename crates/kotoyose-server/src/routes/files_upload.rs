//! 添付ファイルの分割 upload の API (`/admin/files`)。処理は `crate::files` にあり、ここは入出力だけ。
use super::folders::known_place;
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
use kotoyose_domain::Machine;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{future::Future, sync::Arc};

#[derive(Deserialize)]
pub struct CreateBody {
    name: String,
    size: u64,
    /// ファイルを置く機械を決める Place の名前。
    place: String,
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

pub async fn create(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Json(body): Json<CreateBody>,
) -> Result<Json<Value>, UploadError> {
    let work = state.work.enter().map_err(|draining| draining.http())?;
    if body.name.is_empty() {
        return Err(AppError::new(StatusCode::UNPROCESSABLE_ENTITY, "name is required").into());
    }
    let machine = known_place(&*state.config.read().await, &body.place)?
        .on
        .clone();
    if let Machine::Child(_) = machine {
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
