//! 接続の利用制限で止まった turn を、制限が戻ってから続ける (`settings.resume_after_limit`)。
//!
//! 止まった会話は `Resumes` に予定として持ち、turn の metadata にも残して Host の再起動をまたぐ。
//! 再開そのものは、再起動の後の再開と同じ `resume` が行う。
//!
//! - 戻る時刻は CLI の利用枠から読む。読めなければ、間を延ばしながら `RETRIES` の回数だけ試す。
//! - `ASK_AFTER` より先なら、勝手には待たず利用者に聞く。
//! - 同じ接続の会話は 1 つずつ始める。また止まったら、同じモデルを待つ会話の時刻も延ばす。
//! - 委譲の子は続けず、戻ったことを親に知らせる。続けるかは親が決める。
use super::{
    Delegation, Notice, NoticeKind, TaskStatus,
    console::recorded_label,
    merge_child_metadata,
    resume::{self, CONCURRENT_STARTS, Cause, Pending},
    tasks::Mode,
    wake::{effective_auto_wake, settings_from_record},
};
use crate::{
    ADMIN_OWNER, AppState,
    routes::{admin_providers::fresh_status, chat_turn::Resumption},
    turns::LiveTurn,
    usage_windows::{MARGIN, exhausted_until},
};
use chrono::{DateTime, TimeDelta, Utc};
use kotoyose_domain::AuthConfig;
use kotoyose_storage::{InteractionRecord, USAGE_LIMIT_CAUSE, auto_resume, meta};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Semaphore, task::JoinHandle, time::Instant};

/// 利用制限を表す終端のコード。残高切れは、待っても戻らないので含めない。
const LIMIT_CODE: &str = "rate_limited";
/// 戻るのがこれより先なら、待つかを利用者に聞く。
const ASK_AFTER: TimeDelta = TimeDelta::hours(3);
/// 戻る時刻が分からないときに試す間隔。使い切ったら利用者に聞く。
const RETRIES: [TimeDelta; 3] = [
    TimeDelta::minutes(5),
    TimeDelta::minutes(15),
    TimeDelta::hours(1),
];
/// Host が止まっていて予定をこれより過ぎたら、続けてよいかを聞く。
const LATE: TimeDelta = TimeDelta::hours(6);
/// 起動時に予定を探す範囲。週の枠を待つ分を含む。
const LOOKBACK: TimeDelta = TimeDelta::days(14);
const TICK: Duration = Duration::from_secs(15);
const PROBE_WAIT: Duration = Duration::from_secs(60);
/// 同時に止まった会話が、接続の枠を何度も読まないようにする。
const READING_FRESH: Duration = Duration::from_secs(30);

/// 制限の数え方が同じもの。
#[derive(Clone, PartialEq, Eq)]
struct Lane {
    connection: String,
    model: String,
}

impl Lane {
    fn of(row: &InteractionRecord) -> Option<Self> {
        let target = &row.metadata["rewind_target"];
        Some(Self {
            connection: target["connection"].as_str()?.into(),
            model: target["model"].as_str()?.into(),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Phase {
    /// 戻る時刻を調べている。
    Checking,
    Waiting(DateTime<Utc>),
    /// 利用者が決めるまで動かない。
    Ask,
}

#[derive(Clone)]
pub(super) struct Wait {
    lane: Lane,
    pub(super) phase: Phase,
    resets_at: Option<DateTime<Utc>>,
}

impl Wait {
    fn view(&self) -> Value {
        let (state, resume_at) = match self.phase {
            Phase::Checking => ("checking", None),
            Phase::Waiting(at) => ("waiting", Some(at)),
            Phase::Ask => ("ask", None),
        };
        json!({"state": state, "resume_at": resume_at, "resets_at": self.resets_at})
    }
}

/// 制限が戻ったら親に知らせる子。
struct Reminder {
    parent: String,
    at: DateTime<Utc>,
    row: InteractionRecord,
}

#[derive(Default)]
pub(super) struct Limits {
    reminders: Mutex<Vec<Reminder>>,
    readings: tokio::sync::Mutex<HashMap<String, (Instant, Value)>>,
}

/// 接続の枠を読み、`lane` のモデルが使えるようになる時刻を返す。
async fn reset_of(state: &AppState, lane: &Lane) -> Option<DateTime<Utc>> {
    let mut readings = state.delegation.limits.readings.lock().await;
    let known = readings
        .get(&lane.connection)
        .filter(|(at, _)| at.elapsed() < READING_FRESH);
    let status = if let Some((_, status)) = known {
        status.clone()
    } else {
        let subscription = state
            .config
            .read()
            .await
            .connections
            .get(&lane.connection)
            .is_some_and(|conn| matches!(conn.auth, AuthConfig::Subscription { .. }));
        // API キーの接続には、読める枠が無い。
        if !subscription {
            return None;
        }
        let status = tokio::time::timeout(PROBE_WAIT, fresh_status(state, &lane.connection))
            .await
            .ok()??;
        readings.insert(lane.connection.clone(), (Instant::now(), status.clone()));
        status
    };
    exhausted_until(&status, &lane.model, Utc::now())
}

/// 利用制限で止まったか。利用者の停止と Host の再起動による失敗は含めない。
pub(super) fn hit(turn: &LiveTurn) -> bool {
    turn.terminal_error_code().as_deref() == Some(LIMIT_CODE)
        && turn.stopped_at.get().is_none()
        && !turn.stopped_by_restart()
}

fn stopped_mark(phase: &str) -> Value {
    json!({
        (meta::STOPPED): {"cause": USAGE_LIMIT_CAUSE, "at": Utc::now()},
        (meta::AUTO_RESUME): phase,
    })
}

/// 親の turn が利用制限で止まったときに、会話の予約を放す前に呼ぶ。
pub(super) async fn stopped(state: &Arc<AppState>, key: &str, id: i64) {
    match resumable(state, key, id).await {
        Ok(Some((row, lane))) => {
            merge_child_metadata(&state.sessions, id, &stopped_mark(auto_resume::PENDING)).await;
            state.delegation.resumes.insert(
                key,
                Pending {
                    row,
                    cause: Cause::UsageLimit(Wait {
                        lane,
                        phase: Phase::Checking,
                        resets_at: None,
                    }),
                },
            );
            tokio::spawn(decide(state.clone(), key.to_owned(), id));
        }
        Ok(None) => {}
        Err(error) => tracing::error!(%error, "checking a turn stopped by a usage limit failed"),
    }
}

async fn resumable(
    state: &AppState,
    key: &str,
    id: i64,
) -> kotoyose_storage::error::Result<Option<(InteractionRecord, Lane)>> {
    let Some(row) = state.sessions.find_by_id(id).await? else {
        return Ok(None);
    };
    if let Some(reason) = resume::limit_refusal(state, &row, false).await? {
        tracing::info!(conversation = %key, reason, "limited turn is not resumed");
        return Ok(None);
    }
    Ok(Lane::of(&row).map(|lane| (row, lane)))
}

/// 戻る時刻を調べて、待つか聞くかを決める。
async fn decide(state: Arc<AppState>, key: String, id: i64) {
    let Some((row, wait)) = state.delegation.limit_wait(&key, id) else {
        return;
    };
    let resets_at = reset_of(&state, &wait.lane).await;
    let phase = match plan(&state, &key, &row, resets_at).await {
        Ok(phase) => phase,
        Err(error) => {
            tracing::error!(%error, "planning a resume after a usage limit failed");
            Phase::Ask
        }
    };
    apply(&state, &key, id, phase, resets_at).await;
    // 同じモデルを待つほかの会話も、この時刻までは動けない。
    let Some(resets_at) = resets_at else { return };
    for (key, id) in state.delegation.earlier_in(&wait.lane, resets_at + MARGIN) {
        apply(&state, &key, id, until(resets_at), Some(resets_at)).await;
    }
}

fn until(resets_at: DateTime<Utc>) -> Phase {
    if resets_at - Utc::now() > ASK_AFTER {
        Phase::Ask
    } else {
        Phase::Waiting(resets_at + MARGIN)
    }
}

async fn plan(
    state: &AppState,
    key: &str,
    row: &InteractionRecord,
    resets_at: Option<DateTime<Utc>>,
) -> kotoyose_storage::error::Result<Phase> {
    let Ok((settings, chain)) = settings_from_record(row) else {
        return Ok(Phase::Ask);
    };
    // 利用者の送信を挟まない自動の turn として、自動起床と同じ上限で数える。
    if chain >= effective_auto_wake(&*state.config.read().await, &settings) {
        return Ok(Phase::Ask);
    }
    if let Some(resets_at) = resets_at {
        return Ok(until(resets_at));
    }
    let history = state
        .sessions
        .session_history(key, None, None, &[Some(ADMIN_OWNER)])
        .await?;
    let tried = resume::consecutive_resumes(&history, Resumption::LIMIT_ORIGIN);
    Ok(RETRIES
        .get(tried)
        .map_or(Phase::Ask, |delay| Phase::Waiting(Utc::now() + *delay)))
}

/// 予定を変えて DB に残す。会話がもう別の turn へ進んでいたら何もしない。
async fn apply(
    state: &Arc<AppState>,
    key: &str,
    id: i64,
    phase: Phase,
    resets_at: Option<DateTime<Utc>>,
) -> bool {
    let changed = state.delegation.resumes.with(key, |pending| {
        let Cause::UsageLimit(wait) = &mut pending.cause else {
            return false;
        };
        if pending.row.id != id {
            return false;
        }
        wait.phase = phase;
        wait.resets_at = resets_at;
        true
    });
    if changed != Some(true) {
        return false;
    }
    let (value, resume_at) = match phase {
        Phase::Ask => (auto_resume::ASK, None),
        Phase::Waiting(at) => (auto_resume::PENDING, Some(at)),
        Phase::Checking => (auto_resume::PENDING, None),
    };
    merge_child_metadata(
        &state.sessions,
        id,
        &json!({
            (meta::AUTO_RESUME): value,
            (meta::LIMIT_WAIT): {"resume_at": resume_at, "resets_at": resets_at},
        }),
    )
    .await;
    if phase == Phase::Ask {
        crate::push::remind(state, key, id);
    }
    true
}

/// Child が戻らず始められなかった予定を、利用者に任せる。
pub(super) async fn hand_over(state: &Arc<AppState>, key: &str, id: i64) {
    let resets_at = state
        .delegation
        .limit_wait(key, id)
        .and_then(|(_, wait)| wait.resets_at);
    apply(state, key, id, Phase::Ask, resets_at).await;
}

/// 起動時に、前の実行が残した予定を戻す。
pub(super) async fn restore(state: &Arc<AppState>) {
    let rows = match state
        .sessions
        .limited_turns(ADMIN_OWNER, Utc::now() - LOOKBACK)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "loading turns stopped by a usage limit failed");
            return;
        }
    };
    let enabled = state
        .config
        .read()
        .await
        .resume_after_limit()
        .unwrap_or(true);
    for row in rows {
        let time = |field: &str| {
            let at = row.metadata[meta::LIMIT_WAIT][field].as_str()?;
            Some(DateTime::parse_from_rfc3339(at).ok()?.to_utc())
        };
        let (resume_at, resets_at) = (time("resume_at"), time("resets_at"));
        let (id, key) = (row.id, row.conversation_key.clone().unwrap_or_default());
        if row.metadata["agent_origin"] == "subagent" {
            let parent = row.metadata["parent_conversation_key"].as_str();
            match (parent, resume_at) {
                (Some(parent), Some(at)) if enabled => {
                    let parent = parent.to_owned();
                    let reminder = Reminder { parent, at, row };
                    state
                        .delegation
                        .limits
                        .reminders
                        .lock()
                        .unwrap()
                        .push(reminder);
                }
                _ => state.delegation.mark_resume(id, auto_resume::SKIPPED).await,
            }
            continue;
        }
        let latest = match state.sessions.latest_parent_turn(ADMIN_OWNER, &key).await {
            Ok(latest) => latest,
            Err(error) => {
                tracing::error!(%error, "checking a turn stopped by a usage limit failed");
                continue;
            }
        };
        if let Some(latest) = &latest
            && latest.metadata[meta::RESUMED_FROM].as_i64() == Some(id)
        {
            state.delegation.mark_resume(id, auto_resume::DONE).await;
            continue;
        }
        let lane = Lane::of(&row);
        let (Some(lane), true, true) = (lane, enabled, latest.is_some_and(|l| l.id == id)) else {
            state.delegation.mark_resume(id, auto_resume::SKIPPED).await;
            continue;
        };
        let asked = row.metadata[meta::AUTO_RESUME] == auto_resume::ASK;
        let phase = match resume_at {
            _ if asked => Phase::Ask,
            Some(at) if Utc::now() - at > LATE => Phase::Ask,
            Some(at) => Phase::Waiting(at),
            None => Phase::Checking,
        };
        state.delegation.resumes.insert(
            &key,
            Pending {
                row,
                cause: Cause::UsageLimit(Wait {
                    lane,
                    phase,
                    resets_at,
                }),
            },
        );
        if phase == Phase::Checking {
            tokio::spawn(decide(state.clone(), key, id));
        } else if phase == Phase::Ask && !asked {
            apply(state, &key, id, Phase::Ask, resets_at).await;
        }
    }
}

/// Host が動いている間、時刻の来た予定を始める。
pub async fn run(state: Arc<AppState>) {
    let mut starting = Starting::default();
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        starting.start_due(&state, Utc::now()).await;
    }
}

/// 接続ごとの、始めている最中の再開。
struct Starting {
    lanes: BTreeMap<String, JoinHandle<()>>,
    slots: Arc<Semaphore>,
}

impl Default for Starting {
    fn default() -> Self {
        Self {
            lanes: BTreeMap::new(),
            slots: Arc::new(Semaphore::new(CONCURRENT_STARTS)),
        }
    }
}

impl Starting {
    async fn start_due(&mut self, state: &Arc<AppState>, now: DateTime<Utc>) {
        if state.work.is_draining() {
            return;
        }
        self.lanes.retain(|_, start| !start.is_finished());
        for (connection, key) in state.delegation.due_limits(now) {
            if self.lanes.contains_key(&connection) {
                continue;
            }
            let (state, slots) = (state.clone(), self.slots.clone());
            let start = tokio::spawn(async move {
                resume::resume(&state, &slots, &key).await;
            });
            self.lanes.insert(connection, start);
        }
        remind_parents(state, now).await;
    }
}

/// 子が利用制限で止まったことを親に伝える文。戻ったら知らせる約束もここで残す。
pub(super) async fn child_stopped(
    state: &AppState,
    turn: &LiveTurn,
    mode: Mode,
    parent: Option<&str>,
) -> String {
    const REACHED: &str = "The usage limit of this agent's connection was reached.";
    let unknown = format!("{REACHED} It is not known when it resets.");
    let id = turn.meta.interaction_id;
    let Ok(Some(row)) = state.sessions.find_by_id(id).await else {
        return unknown;
    };
    let Some(lane) = Lane::of(&row) else {
        return unknown;
    };
    let Some(resets_at) = reset_of(state, &lane).await else {
        return unknown;
    };
    let told = format!(
        "{REACHED} It resets at {}. Do not use this agent again before then.",
        resets_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    );
    let enabled = state
        .config
        .read()
        .await
        .resume_after_limit()
        .unwrap_or(true);
    let (Some(parent), Mode::Async, true, Phase::Waiting(at)) =
        (parent, mode, enabled, until(resets_at))
    else {
        return told;
    };
    let mut mark = stopped_mark(auto_resume::PENDING);
    mark[meta::LIMIT_WAIT] = json!({"resume_at": at, "resets_at": resets_at});
    merge_child_metadata(&state.sessions, id, &mark).await;
    state
        .delegation
        .limits
        .reminders
        .lock()
        .unwrap()
        .push(Reminder {
            parent: parent.into(),
            at,
            row,
        });
    format!(
        "{told} You will get a notification when it has reset, so you do not need to wait for it."
    )
}

/// 制限が戻った子を親に知らせる。親が先に続けさせていたら知らせない。
async fn remind_parents(state: &Arc<AppState>, now: DateTime<Utc>) {
    let due: Vec<_> = {
        let mut reminders = state.delegation.limits.reminders.lock().unwrap();
        reminders
            .extract_if(.., |reminder| reminder.at <= now)
            .collect()
    };
    for Reminder { parent, row, .. } in due {
        let child = row.conversation_key.clone().unwrap_or_default();
        let history = state
            .sessions
            .session_history(&child, None, None, &[Some(ADMIN_OWNER)])
            .await;
        let untouched = history.is_ok_and(|rows| rows.last().is_some_and(|last| last.id == row.id));
        if !untouched || state.delegation.is_forgotten(ADMIN_OWNER, &parent) {
            state
                .delegation
                .mark_resume(row.id, auto_resume::SKIPPED)
                .await;
            continue;
        }
        let task = row.metadata[meta::TASK_ID].as_str().unwrap_or_default();
        state.delegation.notify(
            ADMIN_OWNER,
            &parent,
            Notice {
                kind: NoticeKind::LimitReset,
                // 子の結果の通知とは別の 1 件として数える。
                task_id: format!("{task}:limit"),
                label: recorded_label(&row).to_owned(),
                conversation_id: child,
                status: TaskStatus::Failed,
                text: String::new(),
                earlier_text_omitted: false,
                error: None,
                worktree: None,
                wake: true,
            },
        );
        state
            .delegation
            .mark_resume(row.id, auto_resume::DONE)
            .await;
        state.delegation.try_wake(state, ADMIN_OWNER, &parent);
    }
}

/// 会話に出した予定への、利用者の操作。
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    /// 聞かれた時刻まで待って続ける。
    Wait,
    Now,
    Cancel,
}

/// 操作を行う。予定が無いか、その操作ができない状態なら false。
pub(crate) async fn act(state: &Arc<AppState>, key: &str, action: Action) -> bool {
    let Some((row, wait)) = state.delegation.limit_wait_of(key) else {
        return false;
    };
    match action {
        Action::Cancel => {
            state.delegation.cancel_resume(key).await;
            true
        }
        Action::Now => resume::start(state, key, true).await.is_ok(),
        Action::Wait => match (wait.phase, wait.resets_at) {
            (Phase::Ask, Some(resets_at)) => {
                let phase = Phase::Waiting(resets_at + MARGIN);
                apply(state, key, row.id, phase, Some(resets_at)).await
            }
            _ => false,
        },
    }
}

impl Delegation {
    fn limit_wait_of(&self, key: &str) -> Option<(InteractionRecord, Wait)> {
        self.resumes.with(key, |pending| match &pending.cause {
            Cause::UsageLimit(wait) => Some((pending.row.clone(), wait.clone())),
            Cause::HostRestart => None,
        })?
    }

    fn limit_wait(&self, key: &str, id: i64) -> Option<(InteractionRecord, Wait)> {
        self.limit_wait_of(key).filter(|(row, _)| row.id == id)
    }

    /// 会話の画面に出す予定。無ければ null。
    pub(crate) fn limit_view(&self, key: &str) -> Value {
        self.limit_wait_of(key)
            .map_or(Value::Null, |(_, wait)| wait.view())
    }

    /// 予定のある会話のすべて。会話一覧の印に使う。
    pub(crate) fn limit_views(&self) -> Vec<(String, Value)> {
        self.resumes.collect(|key, pending| match &pending.cause {
            Cause::UsageLimit(wait) => Some((key.to_owned(), wait.view())),
            Cause::HostRestart => None,
        })
    }

    /// `lane` を待つ会話のうち、`at` より前に始める予定のもの。
    fn earlier_in(&self, lane: &Lane, at: DateTime<Utc>) -> Vec<(String, i64)> {
        self.resumes.collect(|key, pending| match &pending.cause {
            Cause::UsageLimit(wait) if wait.lane == *lane => {
                matches!(wait.phase, Phase::Waiting(planned) if planned < at)
                    .then(|| (key.to_owned(), pending.row.id))
            }
            _ => None,
        })
    }

    /// 時刻の来た会話を、予定の早い順に `(接続, 会話)` で返す。
    /// 止まったばかりの会話がある接続は、戻る時刻が分かるまで始めない。
    fn due_limits(&self, now: DateTime<Utc>) -> Vec<(String, String)> {
        let checking = self.resumes.collect(|_, pending| match &pending.cause {
            Cause::UsageLimit(wait) if wait.phase == Phase::Checking => {
                Some(wait.lane.connection.clone())
            }
            _ => None,
        });
        let mut due = self.resumes.collect(|key, pending| match &pending.cause {
            Cause::UsageLimit(Wait {
                lane,
                phase: Phase::Waiting(at),
                ..
            }) if *at <= now && !checking.contains(&lane.connection) => {
                Some((*at, lane.connection.clone(), key.to_owned()))
            }
            _ => None,
        });
        due.sort();
        due.into_iter()
            .map(|(_, connection, key)| (connection, key))
            .collect()
    }
}

#[cfg(test)]
#[path = "limit_tests.rs"]
mod tests;
