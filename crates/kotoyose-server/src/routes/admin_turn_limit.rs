//! 1 ターンの実行時間の上限 (`settings.turn_timeout_seconds`) の管理 API。
//!
//! 値は通常の設定の書き込み経路 (`commit_config`) で保存する。turn の準備は開始時に
//! 現在の設定から読むため、保存は次のターンから反映される (再起動は要らない)。
use super::chat::require_admin_csrf;
use crate::{auth::RequireAdmin, error::AppError, state::AppState};
use axum::{Json, extract::State, http::StatusCode, http::request::Parts};
use kotoyose_domain::{ConfigV2, DEFAULT_TURN_TIMEOUT_SECONDS, MAX_TURN_TIMEOUT_SECONDS};
use serde_json::{Value, json};
use std::sync::Arc;

fn view(config: &ConfigV2) -> Result<Value, AppError> {
    let configured = config.turn_timeout_seconds()?;
    Ok(json!({
        "seconds": configured.unwrap_or(DEFAULT_TURN_TIMEOUT_SECONDS),
        "configured": configured.is_some(),
        "default": DEFAULT_TURN_TIMEOUT_SECONDS,
        "bounds": {"min": 1, "max": MAX_TURN_TIMEOUT_SECONDS},
    }))
}

/// `GET /admin/settings/turn-timeout`
pub async fn get(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(view(&*state.config.read().await)?))
}

/// `PUT /admin/settings/turn-timeout` — `{seconds: <整数>}` か `{seconds: null}` (既定に戻す)。
pub async fn put(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let seconds = match body.get("seconds") {
        Some(Value::Null) => None,
        Some(value) => Some(value.as_u64().ok_or_else(|| {
            AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "seconds must be an integer or null",
            )
        })?),
        None => {
            return Err(AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "seconds must be an integer or null",
            ));
        }
    };
    let mut guard = state.config.write().await;
    let mut next = guard.clone();
    next.set_turn_timeout_seconds(seconds)?;
    *guard = state.commit_config(next).await?;
    let mut result = view(&guard)?;
    result["status"] = json!("ok");
    Ok(Json(result))
}
