//! Child の接続・place の自動作成の on/off (`settings.child_auto_connections`) の管理 API。
//!
//! 値は通常の設定の書き込み経路 (`commit_config`) で保存する。on に戻したときは接続中の Child へ裏で反映し、
//! それ以外は次の hello (Child の (再) 接続) から反映される。
use super::chat::require_admin_csrf;
use crate::{auth::RequireAdmin, error::AppError, state::AppState};
use axum::{Json, extract::State, http::StatusCode, http::request::Parts};
use kotoyose_domain::ConfigV2;
use serde_json::{Value, json};
use std::sync::Arc;

fn view(config: &ConfigV2) -> Result<Value, AppError> {
    Ok(json!({
        "enabled": config.child_auto_connections()?,
        "configured": config.settings.contains_key(kotoyose_domain::CHILD_AUTO_CONNECTIONS_KEY),
        "default": true,
    }))
}

/// `GET /admin/settings/child-auto-connections`
pub async fn get(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(view(&*state.config.read().await)?))
}

/// `PUT /admin/settings/child-auto-connections` — `{enabled: true|false}` か `{enabled: null}` (既定の on に戻す)。
pub async fn put(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let enabled = match body.get("enabled") {
        Some(Value::Null) => None,
        Some(Value::Bool(enabled)) => Some(*enabled),
        _ => {
            return Err(AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "enabled must be a boolean or null",
            ));
        }
    };
    let (mut result, turned_on) = {
        let mut guard = state.config.write().await;
        let was_enabled = guard.child_auto_connections()?;
        let mut next = guard.clone();
        next.set_child_auto_connections(enabled);
        *guard = state.commit_config(next).await?;
        (
            view(&guard)?,
            !was_enabled && guard.child_auto_connections()?,
        )
    };
    if turned_on {
        // off の間に届いた hello は適用されていないので、接続中の Child に保存済みの hello で作成をやり直す。
        // 応答は待たせない (終わりは `child_auto_runs` で分かる)。
        let state = state.clone();
        tokio::spawn(async move { crate::child_auto_apply::resync_connected(&state).await });
    }
    result["status"] = json!("ok");
    Ok(Json(result))
}
