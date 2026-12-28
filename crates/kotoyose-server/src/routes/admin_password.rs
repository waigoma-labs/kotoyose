//! Console のパスワードを画面から決める管理 API。
//!
//! 書く先は、見張り役が読む設定ファイル (Windows の Host の `host.env`)。見張り役が場所を渡したときだけ使える。
//! 認証は起動のときに決まるので、効くのは次の起動から。
use super::chat::require_admin_csrf;
use crate::{
    auth::RequireAdmin,
    error::AppError,
    settings_file::{self, read, written},
    state::AppState,
};
use axum::{
    Json,
    extract::State,
    http::{StatusCode, request::Parts},
};
use kotoyose_runtime::env_file;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

const PASSWORD: &str = "KOTOYOSE_TOKEN";
const USER: &str = "KOTOYOSE_BASIC_USER";
/// はじめてパスワードを決めるときの利用者名。
const FIRST_USER: &str = "admin";
const MIN_LENGTH: usize = 8;
const MAX_LENGTH: usize = 128;

fn unprocessable(message: impl Into<String>) -> AppError {
    AppError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn view(state: &AppState, text: Option<&str>) -> Result<Value, AppError> {
    let Some(text) = text else {
        return Ok(json!({"available": false, "set": !state.auth.auth_disabled()}));
    };
    let password = written(text, PASSWORD)?;
    let user = match written(text, USER)? {
        Some(user) => user,
        None if state.auth.auth_disabled() => FIRST_USER.into(),
        None => state.auth.basic_user.clone(),
    };
    Ok(json!({
        "available": true,
        "set": !state.auth.auth_disabled(),
        "user": user,
        // 書いたが、まだ起動し直していない。
        "waiting": password != state.auth.admin_token,
        "min_length": MIN_LENGTH,
    }))
}

pub async fn get(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    let text = state.settings_file.as_deref().map(read).transpose()?;
    view(&state, text.as_deref()).map(Json)
}

#[derive(Deserialize)]
pub struct Change {
    password: String,
    /// 今のパスワード。決まっているときだけ要る。
    #[serde(default)]
    current: String,
}

pub async fn put(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(change): Json<Change>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let path = settings_file::path(
        &state,
        "This Host reads its password from the environment. Set KOTOYOSE_TOKEN there.",
    )?;
    if !state.auth.auth_disabled()
        && !state
            .auth
            .verify_password(&state.auth.basic_user, &change.current)
    {
        return Err(unprocessable("The current password is not right."));
    }
    let length = change.password.chars().count();
    if !(MIN_LENGTH..=MAX_LENGTH).contains(&length) {
        return Err(unprocessable(format!(
            "Use {MIN_LENGTH} to {MAX_LENGTH} characters."
        )));
    }
    if change.password.chars().any(char::is_control) {
        return Err(unprocessable(
            "The password has a character that cannot be used.",
        ));
    }

    let _writing = settings_file::lock();
    let mut text = read(path)?;
    if state.auth.auth_disabled() && written(&text, USER)?.is_none() {
        text = env_file::with_value(&text, USER, FIRST_USER);
    }
    text = env_file::with_value(&text, PASSWORD, &change.password);
    let answer = view(&state, Some(&text))?;
    settings_file::replace(path, &text)?;
    tracing::info!("the Console password was changed; it is used from the next start");
    Ok(Json(answer))
}
