//! キューの添付。積む時点と送る時点の両方で、渡してよいかを確かめる。本文のブロックは積むときに作り、
//! id は項目の設定の `files` に残す。
use super::{
    api::{self, PostBody, Ready, Rejection},
    current_settings, merge, send_body,
};
use crate::{
    ADMIN_OWNER,
    error::AppError,
    routes::{
        chat::check_queued_files,
        chat_files::{self, Attached, FileProblem, MAX_ATTACHED, MAX_SHOWN},
    },
    state::AppState,
};
use axum::response::IntoResponse;
use serde_json::{Value, json};
use std::sync::Arc;

const KEY: &str = "files";

/// 項目の設定が持つ添付の id。
pub(super) fn ids(settings: &Value) -> Vec<String> {
    settings[KEY]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// 保存する設定へ添付の id を残す。
pub(super) fn keep(settings: &mut Value, ids: &[String]) {
    settings[KEY] = json!(ids);
}

fn refuse(problem: impl Into<AppError>) -> Rejection {
    problem.into().into_response().into()
}

/// 項目を今の会話の保存値で送れるかを、送るときと同じ組み立てで確かめる。`settings` は正規形。
/// 同意は 987723a4 の規則 (place と cwd が同じときだけ) に従うので、ここで落ちるものは積ませない。
pub(super) async fn check(
    state: &Arc<AppState>,
    key: &str,
    settings: &Value,
    ids: &[String],
) -> Result<Vec<Attached>, Rejection> {
    let item = merge::parse_settings(settings).map_err(api::invalid)?;
    let saved = state
        .sessions
        .get_session_settings(key)
        .await
        .map_err(api::storage)?;
    // 本文は判定に使わない。
    let body = send_body(&current_settings(&item, &saved), json!("."), ids)
        .map_err(|_| api::internal())?;
    let child_consent = super::child_consented(&item, &saved);
    check_queued_files(state.clone(), body, child_consent)
        .await
        .map_err(refuse)
}

/// 添付つきの追加を検証して、ブロックを足した保存の形にする。
pub(super) async fn attach(
    state: &Arc<AppState>,
    key: &str,
    body: &PostBody,
) -> Result<Ready, Rejection> {
    // 空いていれば画面は通常の送信をするので、添付の理由より先に伝える。
    if !state.turns.is_reserved(ADMIN_OWNER, key) {
        return Err(api::idle());
    }
    let ids = chat_files::parse_ids(Some(json!(body.files))).map_err(refuse)?;
    if ids.len() > MAX_ATTACHED {
        return Err(refuse(FileProblem::TooMany));
    }
    // まとめて 1 turn で送るので、見せきれる数を超えて積ませない。
    let mut queued = ids.clone();
    let snapshot = state
        .sessions
        .queue_snapshot(key)
        .await
        .map_err(api::storage)?;
    for id in snapshot
        .items
        .iter()
        .flat_map(|item| self::ids(&item.settings))
    {
        if !queued.contains(&id) {
            queued.push(id);
        }
    }
    if queued.len() > MAX_SHOWN {
        return Err(refuse(FileProblem::TooManyQueued));
    }
    let mut settings = merge::normalize_settings(&body.settings).map_err(api::invalid)?;
    let files = check(state, key, &settings, &ids).await?;
    let mut content = merge::parse_content(&body.content).map_err(api::invalid)?;
    chat_files::prepend_content(&mut content, &files);
    keep(&mut settings, &ids);
    api::ready(&content, settings, files)
}
