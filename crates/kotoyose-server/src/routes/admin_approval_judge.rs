//! 委譲の子の承認の判断役 (`settings.approval_judge`) の管理 API と、判断の記録 (`approval_decisions`) の一覧。
//!
//! 設定は `title_generation` の API と同じ形で、通常の設定の書き込み経路 (`commit_config`) で保存する。
//! GET は設定に加えて、候補に選べる接続の一覧と 1 回呼び出しのカウンタを返す。秘密の値 (key・URL・環境変数) は
//! 返さない。エラー文に値は入れない。記録の一覧は、すでに伏せて 200 文字に切った文だけを返す。
use super::admin_title_generation::{check_candidates, ineligible_code, unprocessable};
use super::chat::require_admin_csrf;
use crate::{auth::RequireAdmin, error::AppError, state::AppState};
use axum::{
    Json,
    extract::{Query, State},
    http::request::Parts,
};
use kotoyose_domain::{
    ApprovalJudge, ConfigV2, JUDGE_DEFAULT_PARENT_WINDOW, JUDGE_DEFAULT_PER_HOUR, JUDGE_KEY,
    JUDGE_MAX_CANDIDATES, JUDGE_MAX_PER_HOUR_RANGE, JUDGE_MODEL_MAX_CHARS,
    JUDGE_PARENT_WINDOW_RANGE, JudgeCandidate,
};
use kotoyose_storage::{
    DECISION_LIST_MAX, DECISION_MAX_ROWS, DECISION_RETENTION_DAYS, DecisionFilter,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// PUT の本文。省略した項目は今の値のまま。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    enabled: Option<bool>,
    max_per_hour: Option<u64>,
    candidates: Option<Vec<JudgeCandidate>>,
    parent_window_seconds: Option<u64>,
}

fn view(state: &AppState, config: &ConfigV2) -> Result<Value, AppError> {
    let settings = config.approval_judge()?;
    let mut isolation_available = None;
    let connections: Vec<Value> = config
        .connections
        .iter()
        .map(|(name, connection)| {
            let reason = ineligible_code(connection, &mut isolation_available);
            json!({
                "name": name,
                "driver": connection.driver,
                "data_policy": connection.data_policy,
                "on": connection.on,
                "eligible": reason.is_none(),
                "reason": reason,
            })
        })
        .collect();
    Ok(json!({
        "enabled": settings.enabled,
        "max_per_hour": settings.max_per_hour,
        "candidates": settings.candidates,
        "parent_window_seconds": settings.parent_window_seconds,
        "active": settings.active(),
        "configured": config.settings.contains_key(JUDGE_KEY),
        "default": {
            "enabled": true,
            "max_per_hour": JUDGE_DEFAULT_PER_HOUR,
            "candidates": [],
            "parent_window_seconds": JUDGE_DEFAULT_PARENT_WINDOW,
        },
        "bounds": {
            "max_candidates": JUDGE_MAX_CANDIDATES,
            "max_per_hour": {
                "min": JUDGE_MAX_PER_HOUR_RANGE.start(),
                "max": JUDGE_MAX_PER_HOUR_RANGE.end(),
            },
            "model_max_chars": JUDGE_MODEL_MAX_CHARS,
            "parent_window_seconds": {
                "min": JUDGE_PARENT_WINDOW_RANGE.start(),
                "max": JUDGE_PARENT_WINDOW_RANGE.end(),
            },
        },
        "connections": connections,
        "counters": state.judge_counters.snapshot(),
    }))
}

/// `GET /admin/settings/approval-judge`
pub async fn get(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    let config = state.config.read().await;
    Ok(Json(view(&state, &config)?))
}

/// `PUT /admin/settings/approval-judge` — `{enabled?, max_per_hour?, parent_window_seconds?, candidates?: [{connection, model}]}`。
/// 省略した項目は今の値のまま。候補の置き換えは全件を送る。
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
            "body must be an object of enabled (boolean), max_per_hour (integer), parent_window_seconds (integer) and candidates (connection, model)",
        )
    })?;
    let mut guard = state.config.write().await;
    let current = guard.approval_judge()?;
    let next_settings = ApprovalJudge {
        enabled: body.enabled.unwrap_or(current.enabled),
        max_per_hour: match body.max_per_hour {
            Some(n) => u32::try_from(n).unwrap_or(u32::MAX),
            None => current.max_per_hour,
        },
        candidates: body.candidates.unwrap_or(current.candidates),
        parent_window_seconds: match body.parent_window_seconds {
            Some(n) => u32::try_from(n).unwrap_or(u32::MAX),
            None => current.parent_window_seconds,
        },
    };
    next_settings.validate()?;
    check_candidates(&guard, &next_settings.candidates)?;
    let mut next = guard.clone();
    next.set_approval_judge(Some(&next_settings))?;
    *guard = state.commit_config(next).await?;
    state.judge_limits.set_per_hour(next_settings.max_per_hour);
    let mut result = view(&state, &guard)?;
    result["status"] = json!("ok");
    Ok(Json(result))
}

#[derive(Deserialize)]
pub struct DecisionsQuery {
    /// 子・親のどちらの会話キーにも当てる。
    conversation: Option<String>,
    task: Option<String>,
    limit: Option<usize>,
}

/// `GET /admin/approval-decisions?conversation=&task=&limit=` — 新しい順。`limit` の既定は 100、上限は 500。
pub async fn decisions(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Query(query): Query<DecisionsQuery>,
) -> Result<Json<Value>, AppError> {
    let blank = |value: Option<String>| value.filter(|value| !value.is_empty());
    let rows = state
        .sessions
        .list_approval_decisions(&DecisionFilter {
            conversation: blank(query.conversation),
            task: blank(query.task),
            limit: query.limit.unwrap_or(0),
        })
        .await?;
    Ok(Json(json!({
        "decisions": rows,
        "retention": {
            "days": DECISION_RETENTION_DAYS,
            "max_rows": DECISION_MAX_ROWS,
            "max_per_request": DECISION_LIST_MAX,
        },
    })))
}

#[cfg(test)]
mod tests;
