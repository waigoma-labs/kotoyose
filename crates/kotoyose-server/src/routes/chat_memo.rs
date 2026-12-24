//! 管理者の Console に、会話のやることメモの読み書きを公開する。書き込みは更新後の全体を返す。
use crate::{auth::RequireAdmin, error::AppError, state::AppState};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{StatusCode, request::Parts},
};
use kotoyose_storage::{
    MemoAdd, MemoChange, MemoItem, MemoKind, MemoRejection, MemoStatus, MemoUpdate, MemoWriter,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// API と道具が返す形。
pub(crate) fn view(items: &[MemoItem]) -> Value {
    let open = items
        .iter()
        .filter(|item| item.status == MemoStatus::Open)
        .count();
    json!({"items": items, "open": open})
}

#[derive(Deserialize)]
pub(crate) struct PatchBody {
    kind: Option<MemoKind>,
    text: Option<String>,
    status: Option<MemoStatus>,
}

fn unprocessable(detail: impl Into<String>) -> AppError {
    AppError::new(StatusCode::UNPROCESSABLE_ENTITY, detail)
}

fn check_key(key: &str) -> Result<(), AppError> {
    if key.trim().is_empty() {
        return Err(unprocessable("conversation key must not be empty"));
    }
    Ok(())
}

fn missing_conversation() -> AppError {
    AppError::new(
        StatusCode::NOT_FOUND,
        MemoRejection::ConversationGone.to_string(),
    )
}

async fn write(state: &AppState, key: &str, change: MemoChange) -> Result<Json<Value>, AppError> {
    check_key(key)?;
    if state.sessions.side_parent(key).await?.is_some() {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "a side chat has no memo",
        ));
    }
    let items = state
        .sessions
        .change_memo(key, MemoWriter::User, change)
        .await?
        .map_err(|rejection| {
            let status = match rejection {
                MemoRejection::ConversationGone | MemoRejection::NotFound(_) => {
                    StatusCode::NOT_FOUND
                }
                MemoRejection::TooManyOpen => StatusCode::CONFLICT,
                MemoRejection::Protected(_)
                | MemoRejection::InvalidText
                | MemoRejection::TooManyChanges => StatusCode::UNPROCESSABLE_ENTITY,
            };
            AppError::new(status, rejection.to_string())
        })?;
    Ok(Json(view(&items)))
}

pub(crate) async fn list(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
) -> Result<Json<Value>, AppError> {
    check_key(&key)?;
    let items = state
        .sessions
        .memo_items(&key)
        .await?
        .ok_or_else(missing_conversation)?;
    Ok(Json(view(&items)))
}

pub(crate) async fn add(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    parts: Parts,
    body: Result<Json<MemoAdd>, JsonRejection>,
) -> Result<Json<Value>, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    let Json(add) = body.map_err(|error| unprocessable(error.body_text()))?;
    let change = MemoChange {
        add: vec![add],
        ..Default::default()
    };
    write(&state, &key, change).await
}

pub(crate) async fn patch(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path((key, id)): Path<(String, String)>,
    parts: Parts,
    body: Result<Json<PatchBody>, JsonRejection>,
) -> Result<Json<Value>, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    let Json(body) = body.map_err(|error| unprocessable(error.body_text()))?;
    let change = MemoChange {
        update: vec![MemoUpdate {
            id,
            kind: body.kind,
            text: body.text,
            status: body.status,
        }],
        ..Default::default()
    };
    write(&state, &key, change).await
}

pub(crate) async fn remove(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path((key, id)): Path<(String, String)>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    let change = MemoChange {
        remove: vec![id],
        ..Default::default()
    };
    write(&state, &key, change).await
}

pub(crate) async fn clear_done(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    let change = MemoChange {
        clear_done: true,
        ..Default::default()
    };
    write(&state, &key, change).await
}
