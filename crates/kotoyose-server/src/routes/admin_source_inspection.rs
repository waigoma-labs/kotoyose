//! 取り込み前の AI 検査の設定 (`settings.source_inspection`) の管理 API。
//! 形は `title_generation` の API と同じ。秘密の値は返さず、エラー文に値は入れない。
use super::admin_title_generation::{check_candidates, connection_choices, unprocessable};
use super::chat::require_admin_csrf;
use crate::{auth::RequireAdmin, error::AppError, state::AppState};
use axum::{Json, extract::State, http::request::Parts};
use kotoyose_domain::{
    ConfigV2, INSPECTION_MAX_PER_HOUR_RANGE, SourceInspection, TITLE_MAX_CANDIDATES,
    TITLE_MODEL_MAX_CHARS, TitleCandidate,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// PUT の本文。省略した項目は今の値のまま。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    enabled: Option<bool>,
    max_per_hour: Option<u32>,
    candidates: Option<Vec<TitleCandidate>>,
}

fn view(state: &AppState, config: &ConfigV2) -> Result<Value, AppError> {
    let settings = config.source_inspection()?;
    Ok(json!({
        "enabled": settings.enabled,
        "max_per_hour": settings.max_per_hour,
        "candidates": settings.candidates,
        "active": settings.active(),
        "bounds": {
            "max_candidates": TITLE_MAX_CANDIDATES,
            "max_per_hour": {
                "min": INSPECTION_MAX_PER_HOUR_RANGE.start(),
                "max": INSPECTION_MAX_PER_HOUR_RANGE.end(),
            },
            "model_max_chars": TITLE_MODEL_MAX_CHARS,
        },
        "connections": connection_choices(config),
        "counters": state.inspections.counters.snapshot(),
    }))
}

/// `GET /admin/settings/source-inspection`
pub async fn get(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    let config = state.config.read().await;
    Ok(Json(view(&state, &config)?))
}

/// `PUT /admin/settings/source-inspection` — `{enabled?, max_per_hour?, candidates?}`。候補は全件を送る。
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
            "body must be an object of enabled (boolean), max_per_hour (integer) and candidates (connection, model)",
        )
    })?;
    let mut guard = state.config.write().await;
    let current = guard.source_inspection()?;
    let next_settings = SourceInspection {
        enabled: body.enabled.unwrap_or(current.enabled),
        max_per_hour: body.max_per_hour.unwrap_or(current.max_per_hour),
        candidates: body.candidates.unwrap_or(current.candidates),
    };
    next_settings.validate()?;
    check_candidates(&guard, &next_settings.candidates)?;
    let mut next = guard.clone();
    next.set_source_inspection(&next_settings)?;
    *guard = state.commit_config(next).await?;
    Ok(Json(view(&state, &guard)?))
}
