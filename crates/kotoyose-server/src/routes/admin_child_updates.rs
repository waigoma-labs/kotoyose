use std::sync::Arc;

use axum::{
    Json,
    extract::State,
    http::{StatusCode, request::Parts},
};
use serde_json::{Value, json};

use crate::{auth::RequireAdmin, error::AppError, state::AppState};

pub async fn view(_admin: RequireAdmin, State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.child_update_fetch.view(&state.update_dir).await)
}

/// 取り込みを裏で始める。HTTP リクエストは完了を待たず、進み具合は `view` の `running` で見る。
pub async fn fetch(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
) -> Result<(StatusCode, Json<Value>), AppError> {
    super::chat::require_admin_csrf(&parts)?;
    state
        .child_update_fetch
        .start(state.update_dir.clone())
        .map_err(|_| {
            AppError::new(
                StatusCode::CONFLICT,
                "A child update fetch is already running.",
            )
        })?;
    Ok((StatusCode::ACCEPTED, Json(json!({"started": true}))))
}
