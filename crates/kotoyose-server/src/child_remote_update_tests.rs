use super::*;

fn offer() -> Offer {
    Offer {
        version: "2.7.0".into(),
        build_id: "b".repeat(40),
        sha256: "c".repeat(64),
        size: 200,
    }
}

fn hello(build: char, allowed: bool) -> Value {
    json!({
        "version": "2.6.0",
        "platform": "linux-x64",
        "build_id": build.to_string().repeat(40),
        "features": ["app-update/1", remote::FEATURE],
        "app_update": {"allowed": allowed},
    })
}

fn status(phase: Phase, error: Option<Failure>, received: u64) -> remote::Status {
    remote::Status {
        allowed: true,
        phase,
        error,
        received,
    }
}

/// 接続済みで許可ありの Child に、要求を 1 件出したところ。
fn requested() -> (RemoteUpdates, Instant) {
    let updates = RemoteUpdates::default();
    let now = Instant::now();
    updates.connected("desk", "one", "cert", &hello('a', true), now);
    updates.begin("desk", "one", Some(&offer()), now).unwrap();
    (updates, now)
}

fn view(updates: &RemoteUpdates, now: Instant) -> Value {
    updates.view("desk", &HashMap::from([("linux-x64", offer())]), now)
}

#[test]
fn each_reason_is_reported_before_anything_is_requested() {
    let now = Instant::now();
    let updates = RemoteUpdates::default();
    let offer = offer();
    let classify = |offer: Option<&Offer>| updates.classify("desk", offer, now);
    assert_eq!(classify(Some(&offer)), Eligibility::Offline);
    let mut old = hello('a', true);
    old["features"] = json!(["app-update/1"]);
    let mut manual = hello('a', true);
    manual["features"] = json!([remote::FEATURE]);
    let mut newer = hello('a', true);
    newer["version"] = json!("2.8.0");
    let mut silent = hello('a', true);
    silent.as_object_mut().unwrap().remove("app_update");
    for (hello, expected) in [
        (hello('a', true), Eligibility::Ready),
        (hello('a', false), Eligibility::NotAllowed),
        // 許可を知らせない hello は、許可なしとして扱う。
        (silent, Eligibility::NotAllowed),
        (hello('b', true), Eligibility::UpToDate),
        (newer, Eligibility::UpToDate),
        (old, Eligibility::AppTooOld),
        (manual, Eligibility::Manual),
    ] {
        updates.connected("desk", "one", "cert", &hello, now);
        assert_eq!(classify(Some(&offer)), expected, "{hello}");
        assert_eq!(
            updates.begin("desk", "one", Some(&offer), now).is_ok(),
            expected == Eligibility::Ready
        );
        updates.forget("desk");
    }
    updates.connected("desk", "one", "cert", &hello('a', true), now);
    assert_eq!(classify(None), Eligibility::NoPackage);
    // 送り口を取った後に接続が入れ替わっていたら、新しい接続の許可で頼まない。
    assert_eq!(
        updates.begin("desk", "older", Some(&offer), now),
        Err(Eligibility::Offline)
    );
}

#[test]
fn success_is_the_same_child_coming_back_with_the_requested_build() {
    let (updates, now) = requested();
    assert_eq!(view(&updates, now)["phase"], "requested");
    assert_eq!(
        updates.begin("desk", "one", Some(&offer()), now),
        Err(Eligibility::Updating)
    );
    updates.status("desk", "one", status(Phase::Downloading, None, 50), now);
    let seen = view(&updates, now);
    assert_eq!(seen["phase"], "downloading");
    assert_eq!(seen["percent"], 25);
    updates.status("desk", "one", status(Phase::Waiting, None, 200), now);
    assert_eq!(view(&updates, now)["phase"], "waiting");
    updates.status("desk", "one", status(Phase::Installing, None, 200), now);
    updates.disconnected("desk", "one", now);
    assert_eq!(view(&updates, now)["phase"], "restarting");
    updates.connected("desk", "two", "cert", &hello('b', true), now);
    let done = view(&updates, now);
    assert_eq!(done["phase"], "updated");
    assert_eq!(done["eligibility"], "up_to_date");
}

#[test]
fn a_child_that_comes_back_unchanged_reports_why() {
    for (error, reason) in [
        (Some(Failure::Setup), "setup"),
        (Some(Failure::Disconnect), "disconnect"),
        (None, "old_build"),
    ] {
        let (updates, now) = requested();
        updates.status("desk", "one", status(Phase::Installing, None, 200), now);
        updates.disconnected("desk", "one", now);
        updates.connected("desk", "two", "cert", &hello('a', true), now);
        updates.status("desk", "two", status(Phase::Idle, error, 0), now);
        let seen = view(&updates, now);
        assert_eq!(seen["phase"], "failed");
        assert_eq!(seen["reason"], reason);
        // 失敗の後は、もう一度頼める。
        assert_eq!(seen["eligibility"], "ready");
    }
}

#[test]
fn another_machine_under_the_same_name_does_not_complete_the_request() {
    let (updates, now) = requested();
    updates.disconnected("desk", "one", now);
    updates.connected("desk", "two", "another-cert", &hello('b', true), now);
    assert_eq!(view(&updates, now)["phase"], Value::Null);
}

#[test]
fn frames_from_a_replaced_connection_are_ignored() {
    let (updates, now) = requested();
    updates.connected("desk", "two", "cert", &hello('a', true), now);
    updates.status("desk", "one", status(Phase::Downloading, None, 50), now);
    updates.refused("desk", "one", Refusal::NotAllowed);
    updates.disconnected("desk", "one", now);
    let seen = view(&updates, now);
    assert_eq!(seen["eligibility"], "updating");
    assert_eq!(seen["phase"], "requested");
}

#[test]
fn refusals_and_child_errors_end_the_request() {
    let (updates, now) = requested();
    // 要求より先に送られた idle は、失敗にしない。
    updates.status(
        "desk",
        "one",
        status(Phase::Idle, Some(Failure::Verify), 0),
        now,
    );
    assert_eq!(view(&updates, now)["phase"], "requested");
    updates.refused("desk", "one", Refusal::NotAllowed);
    let seen = view(&updates, now);
    assert_eq!(seen["reason"], "not_allowed");
    assert_eq!(seen["allowed"], false);
    assert_eq!(seen["eligibility"], "not_allowed");

    let (updates, now) = requested();
    updates.status("desk", "one", status(Phase::Requested, None, 0), now);
    updates.status(
        "desk",
        "one",
        status(Phase::Idle, Some(Failure::Verify), 0),
        now,
    );
    assert_eq!(view(&updates, now)["reason"], "verify");
    // 公開が変わったら、前の版の失敗は出さない。
    let mut next = offer();
    next.build_id = "d".repeat(40);
    let seen = updates.view("desk", &HashMap::from([("linux-x64", next)]), now);
    assert_eq!(seen["phase"], Value::Null);
}

#[test]
fn silence_times_out_but_waiting_for_work_does_not() {
    let later = |now: Instant, seconds| now + Duration::from_secs(seconds);

    let (updates, now) = requested();
    assert_eq!(view(&updates, later(now, 30))["phase"], "requested");
    assert_eq!(view(&updates, later(now, 31))["reason"], "no_response");

    let (updates, now) = requested();
    updates.status("desk", "one", status(Phase::Waiting, None, 200), now);
    assert_eq!(view(&updates, later(now, 86_400))["phase"], "waiting");

    let (updates, now) = requested();
    updates.status("desk", "one", status(Phase::Downloading, None, 50), now);
    assert_eq!(view(&updates, later(now, 601))["reason"], "timeout");

    let (updates, now) = requested();
    updates.status("desk", "one", status(Phase::Installing, None, 200), now);
    updates.disconnected("desk", "one", now);
    let offline = view(&updates, later(now, 601));
    assert_eq!(offline["reason"], "did_not_return");
    // 遅れて新しい build で戻れば、成功にする。
    updates.connected("desk", "two", "cert", &hello('b', true), later(now, 700));
    assert_eq!(view(&updates, later(now, 700))["phase"], "updated");
}

#[test]
fn an_update_started_on_the_child_is_shown_and_not_requested_again() {
    let updates = RemoteUpdates::default();
    let now = Instant::now();
    updates.connected("desk", "one", "cert", &hello('a', true), now);
    updates.status("desk", "one", status(Phase::Deferred, None, 200), now);
    let seen = view(&updates, now);
    assert_eq!(seen["phase"], "deferred");
    assert_eq!(seen["eligibility"], "updating");
    assert_eq!(
        updates.begin("desk", "one", Some(&offer()), now),
        Err(Eligibility::Updating)
    );
}
