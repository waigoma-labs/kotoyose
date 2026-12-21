//! 連続の自動起床の上限の全体の既定 (`settings.auto_wake_default`) の管理 API。
//!
//! 値は通常の設定の書き込み経路 (`commit_config`) で保存する。上限は起床のたびに現在の設定から読むため、
//! 保存は次の起床から反映される (再起動は要らない)。toolset と alias の `background.auto_wake` があれば、
//! そちらが優先する。
use super::chat::require_admin_csrf;
use crate::{auth::RequireAdmin, error::AppError, state::AppState};
use axum::{Json, extract::State, http::StatusCode, http::request::Parts};
use kotoyose_domain::{ConfigV2, DEFAULT_AUTO_WAKE, MAX_AUTO_WAKE};
use serde_json::{Value, json};
use std::sync::Arc;

fn view(config: &ConfigV2) -> Result<Value, AppError> {
    let configured = config.auto_wake_default()?;
    Ok(json!({
        "value": configured.unwrap_or(DEFAULT_AUTO_WAKE),
        "configured": configured.is_some(),
        "default": DEFAULT_AUTO_WAKE,
        "bounds": {"min": 0, "max": MAX_AUTO_WAKE},
    }))
}

/// `GET /admin/settings/auto-wake`
pub async fn get(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(view(&*state.config.read().await)?))
}

fn out_of_range() -> AppError {
    AppError::new(
        StatusCode::BAD_REQUEST,
        format!("value must be an integer from 0 to {MAX_AUTO_WAKE}"),
    )
}

/// `PUT /admin/settings/auto-wake` — `{value: <0〜200>}` か `{value: null}` (既定に戻す)。
/// 0 は自動では起こさない。範囲外の整数は 400、整数でない値は 422。
pub async fn put(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let value = match body.get("value") {
        Some(Value::Null) => None,
        Some(Value::Number(number)) if number.is_i64() || number.is_u64() => Some(
            number
                .as_u64()
                .and_then(|count| u32::try_from(count).ok())
                .filter(|&count| count <= MAX_AUTO_WAKE)
                .ok_or_else(out_of_range)?,
        ),
        _ => {
            return Err(AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "value must be an integer or null",
            ));
        }
    };
    let mut guard = state.config.write().await;
    let mut next = guard.clone();
    next.set_auto_wake_default(value)
        .map_err(|_| out_of_range())?;
    *guard = state.commit_config(next).await?;
    let mut result = view(&guard)?;
    result["status"] = json!("ok");
    Ok(Json(result))
}
