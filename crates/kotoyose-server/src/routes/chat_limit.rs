//! 利用制限で止まった会話の、再開の予定への操作。予定そのものは `/admin/chat/queue/{key}` の `limit` に出す。
use crate::{
    auth::RequireAdmin,
    delegation::{LimitAction, act_on_limit},
    queue::{Rejection, coded, csrf, current},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, request::Parts},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Deserialize)]
pub(crate) struct Body {
    action: LimitAction,
}

/// `POST /admin/chat/limit/{key}` — `{action: "wait"|"now"|"cancel"}`
pub(crate) async fn act(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    parts: Parts,
    Json(body): Json<Body>,
) -> Result<Json<Value>, Rejection> {
    csrf(&parts)?;
    if !act_on_limit(&state, &key, body.action).await {
        return Err(coded(
            StatusCode::CONFLICT,
            "not_waiting",
            "This chat could not be continued. Send a message to go on.",
        ));
    }
    Ok(Json(json!({"queue": current(&state, &key).await?})))
}
