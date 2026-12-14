//! Sources の GitHub 取得に使う既定のトークン (`settings.sources_github_token`) の管理 API。
//!
//! 値は Secret の名前だけ。保存は通常の設定の書き込み経路 (`commit_config`) を通す。
use super::chat::require_admin_csrf;
use crate::{auth::RequireAdmin, error::AppError, state::AppState};
use axum::{Json, extract::State, http::StatusCode, http::request::Parts};
use serde_json::{Value, json};
use std::sync::Arc;

/// `{"secret": 名前 | null, "missing": 名前があって Store に無いとき true}`。
async fn view(state: &AppState, secret: Option<String>) -> Result<Value, AppError> {
    let missing = match &secret {
        Some(name) => match state.secrets.read().await.as_ref() {
            Some(store) => store.get_async(name).await?.is_none(),
            None => true,
        },
        None => false,
    };
    Ok(json!({"secret": secret, "missing": missing}))
}

/// `GET /admin/settings/sources-github-token`
pub async fn get(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    let secret = state.config.read().await.sources_github_token_secret();
    Ok(Json(view(&state, secret).await?))
}

/// `PUT /admin/settings/sources-github-token` — `{"secret": 名前 | null}`。`null` で解除。
/// 名前の形式が不正、または Store に無い名前は 422。
pub async fn put(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let name = match body.get("secret") {
        Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name.clone()),
        _ => {
            return Err(AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "secret must be a string or null",
            ));
        }
    };
    if let Some(name) = &name {
        if !kotoyose_domain::valid_secret_name(name) {
            return Err(AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid secret name",
            ));
        }
        let exists = match state.secrets.read().await.as_ref() {
            Some(store) => store.get_async(name).await?.is_some(),
            None => false,
        };
        if !exists {
            return Err(AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("secret '{name}' not found"),
            ));
        }
    }
    let mut guard = state.config.write().await;
    let mut next = guard.clone();
    next.set_sources_github_token_secret(name.as_deref())?;
    *guard = state.commit_config(next).await?;
    let secret = guard.sources_github_token_secret();
    drop(guard);
    let mut result = view(&state, secret).await?;
    result["status"] = json!("ok");
    Ok(Json(result))
}
