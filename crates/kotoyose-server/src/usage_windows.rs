//! サブスクの 5 時間枠を先に始める (`settings.usage_windows`)。
//!
//! 接続ごとに「次に見る時刻」を持ち、来たら CLI の利用枠を読む。枠が動いていれば戻る時刻まで待ち、
//! 動いていなければ短い文を 1 通送って始める。会話も使用量の記録も作らない。
//!
//! - 送る量を増やさない: 送る前に必ず枠を読む。週の枠を使い切っている間は送らない。
//! - 続けて送らない: 送った枠が CLI の表示に出るまで少しかかる。出るまでは送らずに読み直す。
//! - 失敗を繰り返さない: 失敗のたびに間を延ばす。送っても枠が見えない契約では 1 日待つ。
//! - 状態はメモリだけに持つ。再起動の後は、枠を読み直して続ける。
use crate::{
    oneshot,
    routes::admin_providers::{fresh_status, provider},
    state::AppState,
};
use chrono::{DateTime, Duration, Local, TimeZone, Utc};
use kotoyose_domain::{
    AuthConfig, ConfigV2, Connection, Driver, Placement, StartMode, WindowStart,
};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

/// 見に行く間隔。
const TICK: std::time::Duration = std::time::Duration::from_secs(30);
/// 枠の長さ。
const WINDOW: Duration = Duration::hours(5);
/// 戻る時刻を過ぎてから見に行くまでの余裕 (時計のずれと、分単位の表示の分)。
pub(crate) const MARGIN: Duration = Duration::seconds(90);
/// 決めた時刻に Host が止まっていたとき、遅れて送ってよい幅。
const LATE: Duration = Duration::minutes(30);
/// 枠を使っていないとき、戻る時刻を「今から 5 時間後」と返す CLI がある。その見分けの幅。
const UNUSED: Duration = Duration::minutes(3);
/// 送った枠が CLI の表示に出るまで待つ長さと、その間に読み直す間隔。
const SETTLE: Duration = Duration::minutes(10);
const RECHECK: Duration = Duration::minutes(1);
/// 送ってからこの間は、枠が見えなくても送り直さない。CLI は始まりを前の区切りの時刻に丸めるので、5 時間より短い。
const RESEND: Duration = Duration::minutes(4 * 60 + 30);

/// 使えない理由。
pub(crate) fn ineligible(config: &ConfigV2, id: &str, conn: &Connection) -> Option<&'static str> {
    if !matches!(conn.auth, AuthConfig::Subscription { .. }) {
        return Some("auth");
    }
    if matches!(
        crate::routes::admin_providers::place(config, id, conn),
        Placement::Child(_)
    ) {
        return Some("child");
    }
    // 5 時間枠を読める CLI だけ。Grok は週の枠だけ、Cursor は枠を読めない。
    let known = matches!(
        (conn.driver, provider(conn)),
        (Driver::Claude, "claude") | (Driver::Codex, "codex") | (Driver::Acp, "antigravity")
    );
    (!known).then_some("provider")
}

/// 画面に出す、接続ごとの状況。
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct Status {
    /// 枠が戻る時刻。動いていないか分からなければ無い。
    pub resets_at: Option<DateTime<Utc>>,
    /// 次に枠を見る (要れば送る) 時刻。
    pub next_at: Option<DateTime<Utc>>,
    pub sent_at: Option<DateTime<Utc>>,
    /// 直近の失敗・見送りの理由コード。
    pub problem: Option<&'static str>,
    #[serde(skip)]
    failures: u32,
}

/// 接続ごとの状況と、それを作ったときの設定。設定が変わったら時刻を決め直す。
#[derive(Default)]
pub(crate) struct UsageWindows {
    entries: tokio::sync::Mutex<BTreeMap<String, (WindowStart, Status)>>,
    /// 定期の確認と `Start now` が重なって 2 通送らないようにする。
    running: tokio::sync::Mutex<()>,
    limits: Limits,
}

struct Limits(oneshot::Limits, oneshot::Counters);

impl Default for Limits {
    fn default() -> Self {
        Self(oneshot::Limits::new(1, 60), Default::default())
    }
}

impl UsageWindows {
    pub(crate) async fn status(&self, id: &str) -> Status {
        self.entries
            .lock()
            .await
            .get(id)
            .map(|(_, status)| status.clone())
            .unwrap_or_default()
    }
}

/// CLI から読んだ枠。
#[derive(Debug, PartialEq)]
enum Reading {
    /// 読めなかった。
    Failed(&'static str),
    /// 5 時間枠が動いている。
    Running(DateTime<Utc>),
    /// 週などの長い枠を使い切っていて、送っても断られる。
    Exhausted(DateTime<Utc>),
    /// 動いていない。`visible` は、ほかの枠は読めているか (5 時間枠の無い契約の見分け)。
    Idle { visible: bool },
}

/// Antigravity の枠はモデルの系列ごとに分かれる。`model` が使う系列の名前 (`quota.rs` が付ける label の前半)。
fn antigravity_group(model: &str) -> &'static str {
    let model = model.to_ascii_lowercase();
    if model.contains("argon") {
        "Argon"
    } else if model.contains("claude") || model.contains("gpt") {
        "Claude & GPT"
    } else {
        "Gemini"
    }
}

fn read(
    status: &Value,
    model: &str,
    now: DateTime<Utc>,
    sent_at: Option<DateTime<Utc>>,
) -> Reading {
    if !matches!(status["auth"].as_str(), Some("ok" | "expiring")) {
        return Reading::Failed("login");
    }
    let mut session = None;
    let quota = status["quota"].as_array().map_or(&[][..], Vec::as_slice);
    for window in quota {
        let mut name = window["window"].as_str().unwrap_or_default();
        if window["source"] == "agy_cli_usage" {
            let label = window["label"].as_str().unwrap_or_default();
            match label.split_once(" · ") {
                Some((group, kind)) if group == antigravity_group(model) => {
                    name = if kind == "Session (5h)" { "5h" } else { "7d" };
                }
                // ほかの系列の枠は、このモデルの枠と関係がない。
                _ => continue,
            }
        }
        let used = window["used_percent"].as_f64().unwrap_or(0.0);
        let Some(resets) = window["resets_at"]
            .as_str()
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.to_utc())
            .filter(|at| *at > now)
        else {
            continue;
        };
        if matches!(name, "5h" | "five_hour" | "Current session") {
            session = Some((used, resets));
        } else if used >= 100.0 && (!name.contains('(') || name.contains("all models")) {
            // `Current week (Fable)` のような特定のモデルの枠は、ほかのモデルを止めない。
            return Reading::Exhausted(resets);
        }
    }
    let just_sent = sent_at.is_some_and(|at| now - at < WINDOW);
    match session {
        Some((used, resets)) if used > 0.0 || just_sent || resets - now < WINDOW - UNUSED => {
            Reading::Running(resets)
        }
        _ => Reading::Idle {
            visible: !quota.is_empty(),
        },
    }
}

/// 使い切った枠のうち、`model` を止めているものがすべて戻る時刻。使い切った枠が見えなければ `None`。
pub(crate) fn exhausted_until(
    status: &Value,
    model: &str,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let model = model.to_ascii_lowercase();
    let stops_model = |window: &Value| {
        if window["source"] == "agy_cli_usage" {
            let label = window["label"].as_str().unwrap_or_default();
            return label
                .split_once(" · ")
                .is_none_or(|(group, _)| group == antigravity_group(&model));
        }
        // `Current week (Fable)` は、そのモデルだけを止める。
        let name = window["window"].as_str().unwrap_or_default();
        match name.split_once('(') {
            Some((_, only)) if !only.starts_with("all models") => {
                model.contains(&only.trim_end_matches(')').to_ascii_lowercase())
            }
            _ => true,
        }
    };
    status["quota"]
        .as_array()?
        .iter()
        .filter(|window| {
            window["used_percent"]
                .as_f64()
                .is_some_and(|used| used >= 99.0)
        })
        .filter(|window| stops_model(window))
        .filter_map(|window| DateTime::parse_from_rfc3339(window["resets_at"].as_str()?).ok())
        .map(|at| at.to_utc())
        .filter(|at| *at > now)
        .max()
}

/// `after` より後で、最初に来る決めた時刻。時計の切り替えで無い時刻は飛ばす。
fn next_scheduled<Tz: TimeZone>(
    setting: &WindowStart,
    after: DateTime<Utc>,
    zone: &Tz,
) -> Option<DateTime<Utc>> {
    let times = setting.parsed_times()?;
    let today = after.with_timezone(zone).date_naive();
    (0..=7)
        .map(|offset| today + Duration::days(offset))
        .filter(|day| setting.runs_on(chrono::Datelike::weekday(day)))
        .flat_map(|day| times.iter().map(move |time| day.and_time(*time)))
        .filter_map(|at| zone.from_local_datetime(&at).earliest())
        .map(|at| at.to_utc())
        .filter(|at| *at > after)
        .min()
}

fn first_check(setting: &WindowStart, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    match setting.mode {
        StartMode::Off => None,
        StartMode::Always => Some(now),
        // 直前に過ぎた時刻は、起動が少し遅れただけなら拾う。
        StartMode::Scheduled => next_scheduled(setting, now - LATE, &Local),
    }
}

/// 次に見る時刻。`always` は枠が切れる時、`scheduled` は次の決めた時刻。
fn next_check(
    setting: &WindowStart,
    always: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    match setting.mode {
        StartMode::Off => None,
        StartMode::Always => Some(always),
        StartMode::Scheduled => next_scheduled(setting, now, &Local),
    }
}

fn sent_within(status: &Status, span: Duration, now: DateTime<Utc>) -> bool {
    status.sent_at.is_some_and(|at| now - at < span)
}

/// 読めた枠を `status` に写し、`always` で次に見る時刻を返す。
fn conclude(status: &mut Status, reading: Reading, now: DateTime<Utc>) -> DateTime<Utc> {
    status.problem = None;
    status.resets_at = None;
    let failures = std::mem::take(&mut status.failures);
    match reading {
        Reading::Running(resets) => {
            status.resets_at = Some(resets);
            resets + MARGIN
        }
        Reading::Exhausted(resets) => {
            status.problem = Some("exhausted");
            resets + MARGIN
        }
        Reading::Idle { .. } if sent_within(status, SETTLE, now) => now + RECHECK,
        Reading::Idle { visible: true } => {
            status.problem = Some("no_window");
            now + Duration::days(1)
        }
        Reading::Idle { visible: false } => status.sent_at.unwrap_or(now) + WINDOW + MARGIN,
        Reading::Failed(code) => {
            status.problem = Some(code);
            status.failures = failures + 1;
            now + Duration::minutes(15 << status.failures.min(4))
        }
    }
}

/// 枠を読み、動いていなければ始めて、次に見る時刻を決める。
async fn check(state: &AppState, id: &str, setting: &WindowStart, mut status: Status) -> Status {
    let _running = state.usage_windows.running.lock().await;
    let now = Utc::now();
    let mut reading = match fresh_status(state, id).await {
        Some(live) => read(&live, &setting.model, now, status.sent_at),
        None => return Status::default(),
    };
    if matches!(reading, Reading::Idle { .. }) && !sent_within(&status, RESEND, now) {
        let limits = &state.usage_windows.limits;
        match oneshot::ping(state, id, &setting.model, &limits.0, &limits.1).await {
            Ok(()) => {
                tracing::info!(connection = %id, "started a usage window");
                status.sent_at = Some(Utc::now());
                if let Some(live) = fresh_status(state, id).await {
                    reading = match read(&live, &setting.model, Utc::now(), status.sent_at) {
                        // 送った直後に読めなくても、送れてはいる。
                        Reading::Failed(_) => Reading::Idle { visible: false },
                        read => read,
                    };
                }
            }
            Err(code) => reading = Reading::Failed(code),
        }
    }
    if let Reading::Failed(code) = reading {
        tracing::warn!(connection = %id, reason = code, "could not start a usage window");
    }
    let now = Utc::now();
    let settling = matches!(reading, Reading::Idle { .. }) && sent_within(&status, SETTLE, now);
    let always = conclude(&mut status, reading, now);
    status.next_at = if settling && setting.mode != StartMode::Off {
        Some(always)
    } else {
        next_check(setting, always, now)
    };
    status
}

/// 今の設定に合わせて表を作り直し、見る時刻が来た接続を返す。
async fn due(state: &AppState, now: DateTime<Utc>) -> Vec<(String, WindowStart, Status)> {
    let config = state.config.read().await.clone();
    let settings = config.usage_windows().unwrap_or_default();
    let mut entries = state.usage_windows.entries.lock().await;
    entries.retain(|id, _| settings.contains_key(id));
    let mut due = Vec::new();
    for (id, setting) in settings {
        let usable = config
            .connections
            .get(&id)
            .is_some_and(|conn| ineligible(&config, &id, conn).is_none());
        if !usable {
            entries.remove(&id);
            continue;
        }
        let (known, status) = entries.entry(id.clone()).or_default();
        if *known != setting {
            status.next_at = first_check(&setting, now);
            status.failures = 0;
            // 枠はモデルの系列ごとに分かれることがある。別のモデルには、前に送った文を数えない。
            if known.model != setting.model {
                status.sent_at = None;
            }
            *known = setting.clone();
        }
        if status.next_at.is_some_and(|at| at <= now) {
            due.push((id, setting, status.clone()));
        }
    }
    due
}

async fn store(state: &AppState, id: &str, setting: &WindowStart, status: Status) {
    // 見ている間に設定が変わっていたら、古い結果で次の時刻を上書きしない。
    if let Some((known, entry)) = state.usage_windows.entries.lock().await.get_mut(id)
        && known == setting
    {
        *entry = status;
    }
}

/// 設定を変えた直後に、次に見る時刻を画面へ出せるようにする。
pub(crate) async fn refresh(state: &AppState) {
    due(state, Utc::now()).await;
}

/// 画面の `Check now`。設定の時刻を待たずに 1 回だけ見る。
pub(crate) async fn start_now(state: &AppState, id: &str) -> Option<Status> {
    refresh(state).await;
    let (setting, status) = state.usage_windows.entries.lock().await.get(id)?.clone();
    if setting.model.is_empty() {
        return None;
    }
    let status = check(state, id, &setting, status).await;
    store(state, id, &setting, status.clone()).await;
    Some(status)
}

/// Host が動いている間、枠を見続ける。
pub async fn run(state: Arc<AppState>) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        for (id, setting, status) in due(&state, Utc::now()).await {
            let status = check(&state, &id, &setting, status).await;
            store(&state, &id, &setting, status).await;
        }
    }
}

#[cfg(test)]
#[path = "usage_windows_tests.rs"]
mod tests;
