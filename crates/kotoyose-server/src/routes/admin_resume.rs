//! Host の再起動で止まった会話を起動後に再開するか (`settings.resume_after_restart`) の管理 API。
//! 値は起動のたびに読むので、保存に再起動は要らない。
use super::chat::require_admin_csrf;
use crate::{auth::RequireAdmin, error::AppError, state::AppState};
use axum::{Json, extract::State, http::StatusCode, http::request::Parts};
use kotoyose_domain::{ConfigV2, RESUME_AFTER_RESTART_KEY};
use serde_json::{Value, json};
use std::sync::Arc;

fn view(config: &ConfigV2) -> Result<Value, AppError> {
    Ok(json!({
        "value": config.resume_after_restart()?,
        "configured": config.settings.contains_key(RESUME_AFTER_RESTART_KEY),
        "default": true,
    }))
}

/// `GET /admin/settings/resume-after-restart`
pub async fn get(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(view(&*state.config.read().await)?))
}

/// `PUT /admin/settings/resume-after-restart` — `{value: true|false}` か `{value: null}` (既定に戻す)。
pub async fn put(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let value = match body.get("value") {
        Some(Value::Null) => None,
        Some(Value::Bool(enabled)) => Some(*enabled),
        _ => {
            return Err(AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "value must be true, false or null",
            ));
        }
    };
    let mut guard = state.config.write().await;
    let mut next = guard.clone();
    next.set_resume_after_restart(value);
    *guard = state.commit_config(next).await?;
    let mut result = view(&guard)?;
    result["status"] = json!("ok");
    Ok(Json(result))
}
