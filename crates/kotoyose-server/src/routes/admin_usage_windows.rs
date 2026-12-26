//! サブスクの 5 時間枠を先に始める設定 (`settings.usage_windows`) の管理 API。
use super::admin_title_generation::unprocessable;
use super::chat::require_admin_csrf;
use crate::{
    auth::RequireAdmin,
    error::AppError,
    routes::admin_providers::provider,
    state::AppState,
    usage_windows::{Status, ineligible, refresh, start_now},
};
use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, request::Parts},
};
use kotoyose_domain::{AuthConfig, ConfigV2, WindowStart};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    connections: BTreeMap<String, WindowStart>,
}

async fn view(state: &AppState, config: &ConfigV2) -> Result<Value, AppError> {
    let settings = config.usage_windows()?;
    refresh(state).await;
    let mut rows = Vec::new();
    for (name, conn) in &config.connections {
        // API キーや Local LLM には枠が無いので、一覧にも出さない。
        if !matches!(conn.auth, AuthConfig::Subscription { .. }) {
            continue;
        }
        rows.push(json!({
            "name": name,
            "provider": provider(conn),
            "reason": ineligible(config, name, conn),
            "setting": settings.get(name).cloned().unwrap_or_default(),
            "status": state.usage_windows.status(name).await,
        }));
    }
    Ok(json!({
        "connections": rows,
        // 時刻の設定は Host の時計で動く。
        "host_time": chrono::Local::now().format("%H:%M (UTC%:z)").to_string(),
    }))
}

/// `GET /admin/settings/usage-windows`
pub async fn get(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    let config = state.config.read().await.clone();
    Ok(Json(view(&state, &config).await?))
}

/// `PUT /admin/settings/usage-windows` — `{connections: {<名前>: {mode, model, times?, days?}}}`。全件を送る。
pub async fn put(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    // serde の型エラーは値を含むので、固定の文に置き換える。
    let body: Body = serde_json::from_value(body).map_err(|_| {
        unprocessable(
            "body must map connections to mode (off, always or scheduled), model, times and days",
        )
    })?;
    let config = {
        let mut guard = state.config.write().await;
        for name in body.connections.keys() {
            let conn = guard
                .connections
                .get(name)
                .ok_or_else(|| unprocessable("connection does not exist"))?;
            if ineligible(&guard, name, conn).is_some() {
                return Err(unprocessable("connection has no 5-hour window to start"));
            }
        }
        let mut next = guard.clone();
        next.set_usage_windows(&body.connections)?;
        *guard = state.commit_config(next).await?;
        guard.clone()
    };
    Ok(Json(view(&state, &config).await?))
}

/// `POST /admin/settings/usage-windows/{connection}/start` — 今の枠を見て、動いていなければ始める。
pub async fn start(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(connection): Path<String>,
    parts: Parts,
) -> Result<Json<Status>, AppError> {
    require_admin_csrf(&parts)?;
    start_now(&state, &connection)
        .await
        .map(Json)
        .ok_or_else(|| AppError::new(StatusCode::CONFLICT, "choose a model and save it first"))
}
