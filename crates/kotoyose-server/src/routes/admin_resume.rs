//! 止まった会話を自動で再開するかの管理 API。Host の再起動 (`settings.resume_after_restart`) と
//! 利用制限 (`settings.resume_after_limit`)。値は使うたびに読むので、保存に再起動は要らない。
use super::chat::require_admin_csrf;
use crate::{auth::RequireAdmin, error::AppError, state::AppState};
use axum::{Json, extract::State, http::StatusCode, http::request::Parts};
use kotoyose_domain::{ConfigV2, RESUME_AFTER_LIMIT_KEY, RESUME_AFTER_RESTART_KEY};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone, Copy)]
enum Setting {
    Restart,
    Limit,
}

impl Setting {
    fn view(self, config: &ConfigV2) -> Result<Value, AppError> {
        let (value, key) = match self {
            Self::Restart => (config.resume_after_restart()?, RESUME_AFTER_RESTART_KEY),
            Self::Limit => (config.resume_after_limit()?, RESUME_AFTER_LIMIT_KEY),
        };
        Ok(json!({
            "value": value,
            "configured": config.settings.contains_key(key),
            "default": true,
        }))
    }

    /// `{value: true|false}` か `{value: null}` (既定に戻す)。
    async fn save(self, state: &AppState, parts: &Parts, body: &Value) -> Result<Value, AppError> {
        require_admin_csrf(parts)?;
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
        match self {
            Self::Restart => next.set_resume_after_restart(value),
            Self::Limit => next.set_resume_after_limit(value),
        }
        *guard = state.commit_config(next).await?;
        let mut result = self.view(&guard)?;
        result["status"] = json!("ok");
        Ok(result)
    }
}

/// `GET /admin/settings/resume-after-restart`
pub async fn get(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(Setting::Restart.view(&*state.config.read().await)?))
}

/// `PUT /admin/settings/resume-after-restart`
pub async fn put(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(Setting::Restart.save(&state, &parts, &body).await?))
}

/// `GET /admin/settings/resume-after-limit`
pub async fn get_limit(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(Setting::Limit.view(&*state.config.read().await)?))
}

/// `PUT /admin/settings/resume-after-limit`
pub async fn put_limit(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(Setting::Limit.save(&state, &parts, &body).await?))
}
