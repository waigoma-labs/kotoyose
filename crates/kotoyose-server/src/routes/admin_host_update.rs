use std::sync::Arc;

use axum::{
    Json,
    extract::State,
    http::{StatusCode, request::Parts},
};
use serde::Deserialize;
use serde_json::Value;

use crate::{auth::RequireAdmin, error::AppError, host_update::HostUpdate, state::AppState};

fn conflict(update: &HostUpdate) -> AppError {
    let message = if update.supported() {
        "The host update is busy or this operation is unavailable."
    } else {
        "Automatic host updates are unavailable on this platform."
    };
    AppError::new(StatusCode::CONFLICT, message)
}

pub async fn view(_admin: RequireAdmin, State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(
        state
            .host_update
            .view(state.work.count() + state.turns.running_count())
            .await,
    )
}

pub async fn check(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
) -> Result<StatusCode, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    state
        .host_update
        .try_check()
        .await
        .map_err(|_| conflict(&state.host_update))?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn download(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
) -> Result<StatusCode, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    state
        .host_update
        .start_download()
        .map_err(|_| conflict(&state.host_update))?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize)]
pub struct Apply {
    interrupt: bool,
}

pub async fn apply(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Apply>,
) -> Result<StatusCode, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    state
        .host_update
        .start_apply(state.turns.clone(), state.work.clone(), body.interrupt)
        .map_err(|_| conflict(&state.host_update))?;
    Ok(StatusCode::ACCEPTED)
}

pub async fn restart(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Apply>,
) -> Result<StatusCode, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    if !state.host_update.supervised() {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "Nothing supervises this Host, so it would not come back after exiting.",
        ));
    }
    state
        .host_update
        .start_restart(state.turns.clone(), state.work.clone(), body.interrupt)
        .map_err(|_| {
            AppError::new(
                StatusCode::CONFLICT,
                "An update or restart is already in progress.",
            )
        })?;
    Ok(StatusCode::ACCEPTED)
}

pub async fn cancel(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
) -> Result<StatusCode, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    if state.host_update.cancel_wait(&state.work) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(conflict(&state.host_update))
    }
}
