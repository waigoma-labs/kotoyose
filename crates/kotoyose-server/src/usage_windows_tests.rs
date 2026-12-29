use super::*;
use chrono::FixedOffset;
use serde_json::json;

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text).unwrap().to_utc()
}

fn window(name: &str, used: f64, resets: &str) -> Value {
    json!({"window": name, "used_percent": used, "resets_at": resets})
}

const NOW: &str = "2026-12-25T00:00:00Z";
const LATER: &str = "2026-12-25T03:00:00Z";
const WEEK: &str = "2026-12-30T00:00:00Z";

fn reading(quota: Vec<Value>) -> Reading {
    read(&json!({"auth": "ok", "quota": quota}), "m", at(NOW), None)
}

#[test]
fn a_running_window_is_left_alone_and_a_missing_one_is_started() {
    for name in ["5h", "Current session"] {
        assert_eq!(
            reading(vec![window(name, 0.0, LATER)]),
            Reading::Running(at(LATER))
        );
    }
    // 終わった枠と、週の枠だけのときは、動いていない。
    let ended = window("5h", 80.0, "2026-12-24T23:00:00Z");
    assert_eq!(
        reading(vec![ended, window("7d", 10.0, WEEK)]),
        Reading::Idle { visible: true }
    );
    assert_eq!(reading(vec![]), Reading::Idle { visible: false });
    assert_eq!(
        read(&json!({"auth": "login_required"}), "m", at(NOW), None),
        Reading::Failed("login")
    );
}

#[test]
fn an_unused_window_that_always_ends_in_five_hours_is_not_running() {
    let sliding = json!({"auth": "ok", "quota": [window("5h", 0.0, "2026-12-25T05:00:00Z")]});
    assert_eq!(
        read(&sliding, "m", at(NOW), None),
        Reading::Idle { visible: true }
    );
    // 送った直後なら、同じ値でも動き始めた枠。
    assert_eq!(
        read(&sliding, "m", at(NOW), Some(at("2026-12-24T23:59:50Z"))),
        Reading::Running(at("2026-12-25T05:00:00Z"))
    );
}

#[test]
fn a_window_that_shows_up_late_is_read_again_and_not_started_twice() {
    let sent = at(NOW);
    let mut status = Status {
        sent_at: Some(sent),
        ..Status::default()
    };
    let idle = |visible| Reading::Idle { visible };
    // 送った直後は、まだ出ていないだけかもしれない。
    for visible in [true, false] {
        let soon = sent + Duration::seconds(5);
        assert_eq!(conclude(&mut status, idle(visible), soon), soon + RECHECK);
        assert_eq!(status.problem, None);
    }
    let resets = sent + WINDOW - Duration::minutes(4);
    let after = conclude(&mut status, Reading::Running(resets), sent + RECHECK);
    assert_eq!(after, resets + MARGIN);
    assert_eq!(status.resets_at, Some(resets));
    // 枠が切れたら、また送れる。
    assert!(!sent_within(&status, RESEND, after));

    // 待っても出なければ、枠の無い契約。読めない接続は、送ってから 5 時間後。
    let late = sent + SETTLE;
    assert!(sent_within(&status, RESEND, late));
    assert_eq!(
        conclude(&mut status, idle(false), late),
        sent + WINDOW + MARGIN
    );
    assert_eq!(
        conclude(&mut status, idle(true), late),
        late + Duration::days(1)
    );
    assert_eq!(status.problem, Some("no_window"));
}

#[test]
fn a_used_up_week_stops_sending_but_one_model_does_not() {
    assert_eq!(
        reading(vec![window("7d", 100.0, WEEK)]),
        Reading::Exhausted(at(WEEK))
    );
    assert_eq!(
        reading(vec![window("Current week (all models)", 100.0, WEEK)]),
        Reading::Exhausted(at(WEEK))
    );
    assert_eq!(
        reading(vec![window("Current week (Fable)", 100.0, WEEK)]),
        Reading::Idle { visible: true }
    );
}

#[test]
fn antigravity_looks_only_at_the_windows_of_the_chosen_models_family() {
    let bucket = |label: &str, used: f64, resets: &str| json!({"window": "id", "label": label, "used_percent": used, "resets_at": resets, "source": "agy_cli_usage"});
    let status = json!({"auth": "ok", "quota": [
        bucket("Gemini · Session (5h)", 20.0, LATER),
        bucket("Gemini · Weekly", 40.0, WEEK),
        bucket("Claude & GPT · Weekly", 100.0, WEEK),
        bucket("Argon · Weekly", 10.0, WEEK),
    ]});
    let of = |model| read(&status, model, at(NOW), None);
    assert_eq!(of("gemini-4-hydrogen-high"), Reading::Running(at(LATER)));
    assert_eq!(of("claude-opus"), Reading::Exhausted(at(WEEK)));
    assert_eq!(of("gemini-4-argon"), Reading::Idle { visible: true });
}

#[test]
fn the_next_scheduled_time_follows_the_clock_and_the_days() {
    let zone = FixedOffset::east_opt(9 * 3600).unwrap();
    let setting = WindowStart {
        mode: StartMode::Scheduled,
        model: "m".into(),
        times: vec!["12:00".into(), "07:00".into()],
        days: vec!["mon".into(), "fri".into()],
    };
    // 2026-12-25 は金曜。日本時間 09:00 の次は 12:00、その次は月曜の 07:00。
    let noon = at("2026-12-25T03:00:00Z");
    assert_eq!(next_scheduled(&setting, at(NOW), &zone), Some(noon));
    assert_eq!(
        next_scheduled(&setting, noon, &zone),
        Some(at("2026-12-27T22:00:00Z"))
    );
}

/// 受け取った依頼を控えて `OK` と答える。
#[derive(Default)]
struct Echo(std::sync::Mutex<Vec<kotoyose_runtime::TurnRequest>>);

#[async_trait::async_trait]
impl kotoyose_runtime::AgentDriver for Echo {
    async fn run_turn(
        &self,
        req: kotoyose_runtime::TurnRequest,
    ) -> Result<kotoyose_runtime::TurnStream, kotoyose_runtime::RuntimeError> {
        use kotoyose_domain::TurnEvent;
        self.0.lock().unwrap().push(req);
        Ok(Box::pin(futures_util::stream::iter([
            TurnEvent::TextDelta {
                text: "OK".into(),
                block: None,
            },
            TurnEvent::Done {
                runtime_session_id: None,
                finish_reason: "stop".into(),
            },
        ])))
    }
}

#[tokio::test]
async fn a_codex_connection_gets_one_fixed_message_without_any_permission() {
    let echo = Arc::new(Echo::default());
    let config = ConfigV2::from_yaml_str(
        "version: 2\nconnections:\n  codex: {driver: codex, on: local, auth: {kind: subscription}}\n  child: {driver: claude, on: 'child:pc', auth: {kind: subscription}}\n  agy: {driver: acp, provider: agy-cli, on: local, auth: {kind: subscription}}\n  grok: {driver: acp, provider: grok, on: local, auth: {kind: subscription}}\n",
    )
    .unwrap();
    assert_eq!(ineligible(&config, "agy", &config.connections["agy"]), None);
    assert_eq!(
        ineligible(&config, "grok", &config.connections["grok"]),
        Some("provider")
    );
    assert_eq!(
        ineligible(&config, "codex", &config.connections["codex"]),
        None
    );
    assert_eq!(
        ineligible(&config, "child", &config.connections["child"]),
        Some("child")
    );
    let state = AppState::with_drivers(
        config,
        None,
        kotoyose_storage::StoragePool::memory(),
        crate::auth::AdminAuthConfig::new("admin", None),
        None,
        std::collections::HashMap::from([(
            "codex".to_owned(),
            echo.clone() as Arc<dyn kotoyose_runtime::AgentDriver>,
        )]),
    );
    let limits = Limits::default();
    oneshot::ping(&state, "codex", "mini", &limits.0, &limits.1)
        .await
        .unwrap();
    let seen = echo.0.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].model, "mini");
    assert_eq!(seen[0].approval, oneshot::deny_all_approval());
    assert!(seen[0].mcps.is_empty() && seen[0].oneshot.is_some());
}

#[tokio::test]
async fn a_changed_setting_moves_the_next_check_and_a_removed_one_forgets_it() {
    let yaml = |setting: &str| {
        ConfigV2::from_yaml_str(&format!(
            "version: 2\nconnections:\n  claude: {{driver: claude, on: local, auth: {{kind: subscription}}}}\n{setting}"
        ))
        .unwrap()
    };
    let always = "settings: {usage_windows: {claude: {mode: always, model: haiku}}}\n";
    let off = "settings: {usage_windows: {claude: {mode: 'off', model: haiku}}}\n";
    let state = AppState::new(
        yaml(always),
        None,
        kotoyose_storage::StoragePool::memory(),
        crate::auth::AdminAuthConfig::new("admin", None),
        None,
    );
    let now = Utc::now();
    let (id, setting, mut status) = due(&state, now).await.remove(0);
    status.next_at = Some(now + WINDOW);
    store(&state, &id, &setting, status.clone()).await;
    assert!(due(&state, now).await.is_empty());
    assert_eq!(due(&state, now + WINDOW).await.len(), 1);

    *state.config.write().await = yaml(off);
    assert!(due(&state, now + WINDOW).await.is_empty());
    // 見ている間に設定が変わったら、古い結果は残さない。
    store(&state, &id, &setting, status).await;
    assert_eq!(state.usage_windows.status(&id).await.next_at, None);

    *state.config.write().await = yaml("");
    due(&state, now).await;
    assert!(state.usage_windows.entries.lock().await.is_empty());
}

#[test]
fn a_limited_model_waits_for_every_used_up_window_that_stops_it() {
    let until = |quota: Vec<Value>, model: &str| {
        exhausted_until(&json!({"auth": "ok", "quota": quota}), model, at(NOW))
    };
    let session = || window("Current session", 100.0, LATER);
    assert_eq!(until(vec![session()], "opus"), Some(at(LATER)));
    assert_eq!(
        until(
            vec![session(), window("Current week (all models)", 100.0, WEEK)],
            "opus"
        ),
        Some(at(WEEK))
    );
    let fable = || window("Current week (Fable)", 100.0, WEEK);
    assert_eq!(until(vec![fable()], "claude-opus-5"), None);
    assert_eq!(until(vec![fable()], "claude-fable-5"), Some(at(WEEK)));
    // 使い切っていない枠と、もう戻った枠は待たない。
    assert_eq!(
        until(
            vec![
                window("5h", 60.0, LATER),
                window("7d", 100.0, "2026-12-24T00:00:00Z")
            ],
            "m"
        ),
        None
    );
}
