//! Host の再起動で止まった親の turn を、起動後に CLI のセッションから 1 回だけ続ける。
use super::{
    Delegation, merge_child_metadata,
    recover::{LOOKBACK, same_parent, wait_for_child},
    wake::{parent_child_machine, settings_from_record},
};
use crate::{
    ADMIN_OWNER, AppState,
    routes::chat_turn::{Resumption, TurnOrigin, TurnStart, try_start_reserved_turn},
    turns::LiveTurn,
};
use chrono::{DateTime, TimeDelta, Utc};
use futures_util::StreamExt;
use kotoyose_domain::TurnEvent;
use kotoyose_storage::{InteractionRecord, auto_resume, error::Result, meta};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Semaphore;

/// 再開する時期と回数の条件。止まった理由 (`stopped.cause`) とは分けて持つ。
struct Policy {
    max_age: TimeDelta,
    /// 正常に終わった turn を挟まずに続けて再開する回数の上限。再開のたびに Host が落ちる会話を止める。
    max_consecutive: usize,
}

const AFTER_HOST_RESTART: Policy = Policy {
    max_age: TimeDelta::hours(1),
    max_consecutive: 2,
};

pub(super) const CONCURRENT_STARTS: usize = 2;
/// 最初の出力が来ない turn に、起動の枠を持たせ続ける上限。
const START_HOLD: Duration = Duration::from_secs(60);

/// CLI へ送る文。画面は通知と同じく先頭のブロックを利用者の発言として出さない。
const MESSAGE: &str = "<restart-notification>\nThe Host restarted and interrupted your previous turn. The last command or edit may have been cut off, so check the current state before repeating anything, then continue. Any approval request or question that was still unanswered was not granted; ask again if you still need it.\n</restart-notification>";

/// 起動時に再開すると決めた会話。利用者の操作が入ったら外す。
#[derive(Default)]
pub(super) struct Resumes(Mutex<BTreeMap<String, InteractionRecord>>);

pub(super) enum Attempt {
    Started,
    /// Host がまた止まる。印を残して次の起動で決め直す。
    Deferred,
    Refused,
}

enum Decision {
    Resume,
    /// 前の起動で送った後、印を付ける前に Host が落ちた。
    AlreadyResumed,
    Refuse(&'static str),
}

/// 受け付けを始める前に、再開する turn を決める。先に決めるので、起動直後の利用者の操作が勝つ。
pub async fn plan_resumes(state: &Arc<AppState>) {
    let rows = match state
        .sessions
        .interrupted_turns(ADMIN_OWNER, Utc::now() - LOOKBACK)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "loading interrupted turns failed");
            return;
        }
    };
    let delegation = &state.delegation;
    for row in rows {
        let Some(key) = row.conversation_key.clone() else {
            continue;
        };
        match assess(state, &key, &row).await {
            Ok(Decision::Resume) => {
                delegation.mark_resume(row.id, auto_resume::PENDING).await;
                delegation.resumes.0.lock().unwrap().insert(key, row);
            }
            Ok(Decision::AlreadyResumed) => {
                delegation.mark_resume(row.id, auto_resume::DONE).await;
            }
            Ok(Decision::Refuse(reason)) => {
                tracing::info!(conversation = %key, reason, "interrupted turn is not resumed");
                delegation.mark_resume(row.id, auto_resume::SKIPPED).await;
            }
            // 印を付けなければ、失敗として知らせたまま次の起動で確かめ直す。
            Err(error) => tracing::error!(%error, "checking an interrupted turn failed"),
        }
    }
}

async fn assess(state: &AppState, key: &str, row: &InteractionRecord) -> Result<Decision> {
    let Some(latest) = state.sessions.latest_parent_turn(ADMIN_OWNER, key).await? else {
        return Ok(Decision::Refuse("the conversation is gone"));
    };
    if latest.metadata[meta::RESUMED_FROM].as_i64() == Some(row.id) {
        return Ok(Decision::AlreadyResumed);
    }
    if latest.id != row.id {
        return Ok(Decision::Refuse("a later turn exists"));
    }
    Ok(refusal(state, key, row)
        .await?
        .map_or(Decision::Resume, Decision::Refuse))
}

/// 止まった turn を今も再開してよいか。起動する直前にも同じ条件で確かめる。
async fn refusal(
    state: &AppState,
    key: &str,
    row: &InteractionRecord,
) -> Result<Option<&'static str>> {
    let policy = AFTER_HOST_RESTART;
    let reason = if !state
        .config
        .read()
        .await
        .resume_after_restart()
        .unwrap_or(true)
    {
        "resuming is turned off"
    } else if row.metadata[meta::RESUMABLE] != true {
        "not an owner chat turn"
    } else if row.metadata[meta::STOP_REQUESTED] == true {
        "stopped by the owner"
    } else if stopped_at(row).is_none_or(|at| Utc::now() - at > policy.max_age) {
        "interrupted too long ago"
    } else if settings_from_record(row).is_err() {
        "no saved turn settings"
    } else if session_id(state, row).await?.is_none() {
        "no CLI session to resume"
    } else {
        let history = state
            .sessions
            .session_history(key, None, None, &[Some(ADMIN_OWNER)])
            .await?;
        if consecutive_resumes(&history) < policy.max_consecutive {
            return Ok(None);
        }
        "resumed too many times in a row"
    };
    Ok(Some(reason))
}

fn stopped_at(row: &InteractionRecord) -> Option<DateTime<Utc>> {
    let at = row.metadata[meta::STOPPED]["at"].as_str()?;
    DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// 再開先の CLI セッション。会話を続けられない接続は None。
async fn session_id(state: &AppState, row: &InteractionRecord) -> Result<Option<String>> {
    let target = &row.metadata["rewind_target"];
    if target["driver"] == "openai" {
        return Ok(None);
    }
    if let Some(id) = row.metadata[meta::RESUME_SESSION].as_str() {
        return Ok(Some(id.into()));
    }
    // Child は途中で ID を知らせない。引き継いだセッションに出力が出ていれば、依頼はそこへ届いている。
    let Some(id) = target["child_session"].as_str() else {
        return Ok(None);
    };
    if target["driver"] != "claude" && target["driver"] != "codex" {
        return Ok(None);
    }
    let answered = state
        .sessions
        .list_events(row.id)
        .await?
        .iter()
        .any(|event| {
            matches!(
                event.kind.as_str(),
                "text_delta" | "thinking_delta" | "tool_call"
            )
        });
    Ok(answered.then(|| id.into()))
}

/// 古い順の履歴の末尾で、正常に終わった turn を挟まずに続いた再開の回数。
fn consecutive_resumes(rows: &[InteractionRecord]) -> usize {
    rows.iter()
        .rev()
        .filter(|row| row.metadata["agent_origin"] != "subagent")
        .take_while(|row| row.status != "completed")
        .filter(|row| row.metadata[meta::TURN_ORIGIN] == Resumption::ORIGIN)
        .count()
}

impl Delegation {
    pub(crate) fn resume_pending(&self, key: &str) -> bool {
        self.resumes.0.lock().unwrap().contains_key(key)
    }

    pub(super) fn pending_resumes(&self) -> Vec<String> {
        self.resumes.0.lock().unwrap().keys().cloned().collect()
    }

    /// 利用者が会話を操作したので再開をやめる。止まった turn は失敗として知らせる。
    pub(crate) async fn cancel_resume(&self, key: &str) {
        let row = self.resumes.0.lock().unwrap().remove(key);
        if let Some(row) = row {
            self.mark_resume(row.id, auto_resume::SKIPPED).await;
        }
    }

    async fn mark_resume(&self, id: i64, value: &str) {
        merge_child_metadata(&self.sessions, id, &json!({ (meta::AUTO_RESUME): value })).await;
    }
}

/// `plan_resumes` が残した会話を 1 つ再開する。
pub(super) async fn resume(state: &Arc<AppState>, slots: &Semaphore, key: &str) -> Attempt {
    let delegation = &state.delegation;
    let row = delegation.resumes.0.lock().unwrap().get(key).cloned();
    let Some(row) = row else {
        return Attempt::Refused;
    };
    let Ok((settings, wake_chain)) = settings_from_record(&row) else {
        delegation.cancel_resume(key).await;
        return Attempt::Refused;
    };
    let child = parent_child_machine(&*state.config.read().await, &settings);
    if let Some(child) = &child
        && !wait_for_child(state, child).await
    {
        tracing::info!(conversation = %key, child, "resume skipped: the Child did not reconnect");
        delegation.cancel_resume(key).await;
        return Attempt::Refused;
    }
    let _slot = slots.acquire().await.expect("resume semaphore stays open");
    if state.work.is_draining() {
        return Attempt::Deferred;
    }
    let Ok(lease) = state.turns.reserve(ADMIN_OWNER, key) else {
        delegation.cancel_resume(key).await;
        return Attempt::Refused;
    };
    // 待つ間に設定や会話が変わっていないかを、予約の中で確かめる。
    let session = match (
        same_parent(state, key, row.id).await,
        refusal(state, key, &row).await,
        session_id(state, &row).await,
    ) {
        (Ok(true), Ok(None), Ok(Some(session))) => session,
        _ => {
            delegation.cancel_resume(key).await;
            return Attempt::Refused;
        }
    };
    let body = serde_json::from_value(json!({
        "model": settings.model,
        "selection": settings.selection,
        "cwd": settings.cwd,
        "reasoning_effort": settings.reasoning_effort,
        "stream": true,
        "messages": [{"role": "user", "content": MESSAGE}],
    }));
    // 利用者の操作と取り合う。先に取り出した方が勝つ。
    if delegation.resumes.0.lock().unwrap().remove(key).is_none() {
        return Attempt::Refused;
    }
    let started = match body {
        Ok(body) => {
            let start = TurnStart {
                policy: None,
                owner: ADMIN_OWNER.into(),
                conversation_key: key.into(),
                body,
                approvals: settings.approvals,
                origin: TurnOrigin::Resume(Resumption {
                    interrupted: row.id,
                    session,
                    candidate: row.model.clone(),
                    wake_chain,
                }),
                default_timeout_seconds: None,
            };
            try_start_reserved_turn(state.clone(), start, Some(lease))
                .await
                .map_err(|failure| format!("{failure:?}"))
        }
        Err(error) => Err(error.to_string()),
    };
    match started {
        Ok(turn) => {
            delegation.mark_resume(row.id, auto_resume::DONE).await;
            let _ = tokio::time::timeout(START_HOLD, first_output(&turn)).await;
            Attempt::Started
        }
        Err(error) => {
            tracing::warn!(conversation = %key, error, "resume could not start");
            delegation.mark_resume(row.id, auto_resume::SKIPPED).await;
            Attempt::Refused
        }
    }
}

async fn first_output(turn: &LiveTurn) {
    let mut events = std::pin::pin!(turn.subscribe(-1));
    while let Some((_, event)) = events.next().await {
        if matches!(
            event,
            TurnEvent::TextDelta { .. }
                | TurnEvent::ThinkingDelta { .. }
                | TurnEvent::ToolCall { .. }
                | TurnEvent::PermissionRequest { .. }
                | TurnEvent::Done { .. }
                | TurnEvent::Error { .. }
        ) {
            return;
        }
    }
}

#[cfg(test)]
#[path = "resume_tests.rs"]
mod tests;
