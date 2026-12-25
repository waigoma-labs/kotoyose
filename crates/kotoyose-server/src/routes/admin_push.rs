//! Web Push の端末の管理 API (`/admin/push/*`)。秘密鍵・endpoint・購読の鍵は返さない。
//!
//! - `GET /admin/push/key` → `{"public_key": "…"}` (ブラウザの `applicationServerKey`)。
//! - `GET /admin/push/subscriptions` → `{"subscriptions": [{"id", "device", "created_at", "last_success_at"}]}`。
//! - `POST /admin/push/subscriptions` (CSRF) `{"endpoint", "keys": {"p256dh", "auth"}}` → 登録した 1 件。
//!   同じ endpoint は上書き。`id` は endpoint の SHA-256 の先頭 32 桁の 16 進。
//!   endpoint や鍵が使えなければ 422、上限なら 409。
//! - `DELETE /admin/push/subscriptions/{id}` (CSRF) → `{"deleted": bool}`。
//! - `POST /admin/push/subscriptions/{id}/test` (CSRF) → `{"sent": true}`。無ければ 404、
//!   購読が失効していれば 410 (消す)、push サービスが受け付けなければ 502。

use crate::push::{Delivery, PushError, device_name};
use crate::{auth::RequireAdmin, error::AppError, state::AppState};
use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, header::USER_AGENT, request::Parts},
};
use kotoyose_storage::PushSubscription;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

use super::chat::require_admin_csrf;

impl From<PushError> for AppError {
    fn from(error: PushError) -> Self {
        let status = match error {
            PushError::Storage(error) => return error.into(),
            PushError::Endpoint | PushError::Keys => StatusCode::UNPROCESSABLE_ENTITY,
            PushError::Full => StatusCode::CONFLICT,
            PushError::KeyFile(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        AppError::new(status, error.to_string())
    }
}

fn view(row: &PushSubscription) -> Value {
    json!({
        "id": row.id,
        "device": row.device,
        "created_at": row.created_at,
        "last_success_at": row.last_success_at,
    })
}

pub(crate) async fn public_key(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(json!({"public_key": state.push.public_key()?})))
}

pub(crate) async fn list(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    let rows = state.push.list().await?;
    Ok(Json(
        json!({"subscriptions": rows.iter().map(view).collect::<Vec<_>>()}),
    ))
}

/// ブラウザの `PushSubscription.toJSON()` の形。
#[derive(Deserialize)]
pub(crate) struct SubscriptionBody {
    endpoint: String,
    keys: SubscriptionKeys,
}

#[derive(Deserialize)]
struct SubscriptionKeys {
    p256dh: String,
    auth: String,
}

pub(crate) async fn register(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<SubscriptionBody>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let agent = parts
        .headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    // 最初に数える未読の基準を、登録の時点で決めておく (以後に終わった turn を知らせるため)。
    state.sessions.read_baseline(crate::ADMIN_OWNER).await?;
    let row = state
        .push
        .register(
            body.endpoint,
            body.keys.p256dh,
            body.keys.auth,
            device_name(agent),
        )
        .await?;
    Ok(Json(view(&row)))
}

pub(crate) async fn remove(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    Ok(Json(json!({"deleted": state.push.remove(&id).await?})))
}

pub(crate) async fn test(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    match state.push.test(&id).await? {
        None => Err(AppError::new(StatusCode::NOT_FOUND, "device not found")),
        Some(Delivery::Sent) => Ok(Json(json!({"sent": true}))),
        Some(Delivery::Gone) => Err(AppError::new(
            StatusCode::GONE,
            "This device's subscription has expired. Turn notifications on again on that device.",
        )),
        Some(Delivery::Failed(status)) => Err(AppError::new(
            StatusCode::BAD_GATEWAY,
            match status {
                Some(status) => {
                    format!("The push service refused the notification (status {status})")
                }
                None => "The push service could not be reached".into(),
            },
        )),
    }
}
