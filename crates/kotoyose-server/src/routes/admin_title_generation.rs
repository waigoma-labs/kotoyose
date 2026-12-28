//! 会話タイトルの自動生成 (`settings.title_generation`) の管理 API。
//!
//! 値は通常の設定の書き込み経路 (`commit_config`) で保存する。GET は設定に加えて、候補に選べる接続の一覧と
//! 1 回呼び出しのカウンタを返す。秘密の値 (key・URL・環境変数) は返さない。エラー文に値は入れない。
use super::chat::require_admin_csrf;
use crate::{auth::RequireAdmin, error::AppError, oneshot::needs_isolation, state::AppState};
use axum::{Json, extract::State, http::StatusCode, http::request::Parts};
use kotoyose_domain::{
    ConfigV2, Driver, TITLE_DEFAULT_PER_HOUR, TITLE_MAX_CANDIDATES, TITLE_MAX_PER_HOUR_RANGE,
    TITLE_MODEL_MAX_CHARS, TitleCandidate, TitleGeneration, oneshot_eligibility,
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
    candidates: Option<Vec<TitleCandidate>>,
}

pub(super) fn unprocessable(message: &str) -> AppError {
    AppError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

/// 候補に選べない理由コード。適格さ (`oneshot_eligibility`) の後に、隔離が要るのに使えないことを見る。
/// `bwrap` の有無は隔離が要る接続があるときだけ調べる。
fn ineligible_code(
    connection: &kotoyose_domain::Connection,
    isolation_available: &mut Option<bool>,
) -> Option<&'static str> {
    if let Err(reason) = oneshot_eligibility(connection) {
        return Some(reason.code());
    }
    if connection.driver == Driver::Claude && needs_isolation(connection) {
        let available =
            *isolation_available.get_or_insert_with(kotoyose_runtime::isolation::bwrap_available);
        if !available {
            return Some("isolation");
        }
    }
    None
}

/// 候補に選べる接続の一覧。選べない接続も、理由コードを付けて返す。
pub(super) fn connection_choices(config: &ConfigV2) -> Vec<Value> {
    let mut isolation_available = None;
    config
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
        .collect()
}

fn view(state: &AppState, config: &ConfigV2) -> Result<Value, AppError> {
    let settings = config.title_generation()?;
    Ok(json!({
        "enabled": settings.enabled,
        "max_per_hour": settings.max_per_hour,
        "candidates": settings.candidates,
        "configured": config.settings.contains_key(kotoyose_domain::TITLE_GENERATION_KEY),
        "default": {"enabled": true, "max_per_hour": TITLE_DEFAULT_PER_HOUR, "candidates": []},
        "bounds": {
            "max_candidates": TITLE_MAX_CANDIDATES,
            "max_per_hour": {
                "min": TITLE_MAX_PER_HOUR_RANGE.start(),
                "max": TITLE_MAX_PER_HOUR_RANGE.end(),
            },
            "model_max_chars": TITLE_MODEL_MAX_CHARS,
        },
        "connections": connection_choices(config),
        "counters": state.title_counters.snapshot(),
    }))
}

/// `GET /admin/settings/title-generation`
pub async fn get(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    let config = state.config.read().await;
    Ok(Json(view(&state, &config)?))
}

/// 候補の接続が存在し、1 回呼び出しに使える種類かを確かめる (実行時は飛ばすだけ。422 にするのは PUT だけ)。
/// 隔離の可否は環境による一時的なもので、設定の正否にしないので見ない。
pub(super) fn check_candidates(
    config: &ConfigV2,
    candidates: &[TitleCandidate],
) -> Result<(), AppError> {
    for (index, candidate) in candidates.iter().enumerate() {
        let connection = config
            .connections
            .get(&candidate.connection)
            .ok_or_else(|| {
                unprocessable(&format!("candidates[{index}]: connection does not exist"))
            })?;
        if let Err(reason) = oneshot_eligibility(connection) {
            return Err(unprocessable(&format!(
                "candidates[{index}]: connection cannot be used ({})",
                reason.code()
            )));
        }
    }
    Ok(())
}

/// `PUT /admin/settings/title-generation` — `{enabled?, max_per_hour?, candidates?: [{connection, model}]}`。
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
            "body must be an object of enabled (boolean), max_per_hour (integer) and candidates (connection, model, effort)",
        )
    })?;
    let mut guard = state.config.write().await;
    let current = guard.title_generation()?;
    let next_settings = TitleGeneration {
        enabled: body.enabled.unwrap_or(current.enabled),
        max_per_hour: match body.max_per_hour {
            Some(n) => u32::try_from(n).unwrap_or(u32::MAX),
            None => current.max_per_hour,
        },
        candidates: body.candidates.unwrap_or(current.candidates),
    };
    next_settings.validate()?;
    check_candidates(&guard, &next_settings.candidates)?;
    let mut next = guard.clone();
    next.set_title_generation(Some(&next_settings))?;
    *guard = state.commit_config(next).await?;
    state.title_limits.set_per_hour(next_settings.max_per_hour);
    let mut result = view(&state, &guard)?;
    result["status"] = json!("ok");
    Ok(Json(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use kotoyose_storage::StoragePool;
    use tower::ServiceExt;

    fn state() -> Arc<AppState> {
        let config: ConfigV2 = serde_yaml_ng::from_str(
            "version: 2\nconnections:\n  local: {driver: openai, on: local, auth: {kind: local_llm, base_url: 'http://localhost:9/v1'}}\n",
        )
        .unwrap();
        AppState::new(
            config,
            None,
            StoragePool::memory(),
            crate::auth::AdminAuthConfig::new("admin", None),
            None,
        )
    }

    async fn send(state: &Arc<AppState>, method: &str, body: Option<Value>) -> Value {
        let mut request = Request::builder()
            .method(method)
            .uri("http://localhost/admin/settings/title-generation")
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1")
            .header("content-type", "application/json");
        if method == "GET" {
            request = request.header("accept", "application/json");
        }
        let request = request
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .unwrap();
        let response = crate::build_router(state.clone())
            .oneshot(request)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }

    #[tokio::test]
    async fn put_applies_max_per_hour_to_the_running_limit() {
        let state = state();
        let now = std::time::Instant::now();
        assert_eq!(state.title_limits.remaining_at(now), 60);
        send(&state, "PUT", Some(json!({"max_per_hour": 5}))).await;
        assert_eq!(state.title_limits.remaining_at(now), 5);
        for _ in 0..5 {
            assert!(state.title_limits.try_consume());
        }
        assert!(!state.title_limits.try_consume());
        // 上げると、使った分を残したまま増える。
        send(&state, "PUT", Some(json!({"max_per_hour": 8}))).await;
        assert_eq!(
            state.title_limits.remaining_at(std::time::Instant::now()),
            3
        );
    }

    #[tokio::test]
    async fn get_reports_the_counters() {
        let state = state();
        state.title_counters.call();
        state.title_counters.call();
        state.title_counters.success();
        state.title_counters.failure("language");
        state.title_counters.failure("timeout");
        state.title_counters.failure("language");
        state.title_counters.skipped("budget");
        state.title_counters.cooled("rate_limited");
        state.title_counters.tokens(10, 4);
        let body = send(&state, "GET", None).await;
        assert_eq!(
            body["counters"],
            json!({
                "calls": 2, "successes": 1,
                "failures": {"language": 2, "timeout": 1}, "last_error": "language",
                "skipped": {"budget": 1}, "cooled": {"rate_limited": 1},
                "input_tokens": 10, "output_tokens": 4
            })
        );
    }
}
