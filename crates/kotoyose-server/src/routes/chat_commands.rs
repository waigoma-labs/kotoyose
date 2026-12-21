//! 管理者の Console に、会話のバックグラウンドのコマンドの一覧と取消を公開する。
use crate::{auth::RequireAdmin, commands::console, error::AppError, state::AppState};
use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, request::Parts},
};
use serde_json::Value;
use std::sync::Arc;

/// 会話のコマンドの一覧。
pub(crate) async fn list(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
) -> Result<Json<Value>, AppError> {
    if key.trim().is_empty() {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "conversation key must not be empty",
        ));
    }
    Ok(Json(console::list(&state, &key).await))
}

/// 管理者として 1 本を取り消す。結果を agent が読んだ扱いにはしない。
pub(crate) async fn cancel(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path((key, id)): Path<(String, String)>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    console::cancel(&state, &key, &id)
        .await
        .map(Json)
        .ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "Unknown command"))
}
