//! バックグラウンドのコマンドの終わりから、親の会話の自動起床・既読・データポリシー・会話の削除までを、
//! 実プロセスで確かめる (`/v1/mcp` の道具を、親 turn に結んだ grant で呼ぶ)。Linux。
#![cfg(target_os = "linux")]
use super::delegation_wake::{end_parent, start_parent, start_parent_task};
use super::*;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use kotoyose_domain::approval::{ApprovalPolicy, PresetId, TurnApproval};
use kotoyose_server::{
    build_router,
    commands::{CommandAccess, Place},
};
use tower::ServiceExt;

/// 親 turn に結んだ、コマンドを動かせる grant (承認は Full で、札は要らない)。作業フォルダは `a`。
fn commands_grant(h: &Harness, key: &str, parent: &Arc<LiveTurn>) -> Arc<Grant> {
    let grant = h
        .state
        .delegation
        .issue(GrantSpec {
            owner: "admin".into(),
            policy: None,
            parent_alias: "boss".into(),
            parent_conversation_key: key.into(),
            approvals: true,
            parent_compose: None,
            origin: TurnOrigin::Direct,
        })
        .unwrap();
    h.state.delegation.attach(&grant, parent.clone());
    assert!(grant.allow_commands(CommandAccess {
        cwd: Some(h.dir("a")),
        place: Place::Local,
        approval: TurnApproval::Policy(ApprovalPolicy::preset(PresetId::Full)),
        gated: true,
        secrets: Vec::new(),
        approvals: None,
        folder: None,
    }));
    grant
}

async fn call(h: &Harness, grant: &Grant, name: &str, arguments: Value) -> (bool, Value) {
    h.state.set_self_url("0.0.0.0:7777".parse().unwrap());
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}});
    let request = Request::builder()
        .method("POST")
        .uri("http://127.0.0.1:7777/v1/mcp")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {}", grant.token))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = build_router(h.state.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let result = &body["result"];
    let text = result["content"][0]["text"].as_str().expect("text content");
    (
        result["isError"].as_bool().expect("isError"),
        serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
    )
}

async fn start(h: &Harness, grant: &Grant, command: &str) -> String {
    let (is_error, value) = call(h, grant, "start_command", json!({"command": command})).await;
    assert!(!is_error, "{value}");
    value["command_id"].as_str().unwrap().to_owned()
}

/// 表の行が終わるまで待つ (台帳は読まない: `command_status` は読んだ印を付けてしまうため)。
async fn ended(h: &Harness, key: &str, id: &str) -> kotoyose_storage::BackgroundCommand {
    for _ in 0..1000 {
        if let Some(row) = h
            .state
            .sessions
            .get_command("admin", key, id)
            .await
            .unwrap()
            && !row.is_running()
        {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the command never ended");
}

async fn delivered(h: &Harness, key: &str, id: &str) -> bool {
    for _ in 0..500 {
        let row = h
            .state
            .sessions
            .get_command("admin", key, id)
            .await
            .unwrap();
        if row.is_some_and(|row| row.delivered_at.is_some()) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// コマンドの通知で起こされた turn の入力。
async fn command_wake(h: &Harness) -> TurnRequest {
    until(|| {
        h.script
            .requests()
            .iter()
            .any(|req| task_of(req).starts_with("<command-notification>"))
    })
    .await;
    h.script
        .requests()
        .into_iter()
        .find(|req| task_of(req).starts_with("<command-notification>"))
        .unwrap()
}

#[tokio::test]
async fn an_idle_parent_is_woken_with_the_end_of_the_output_when_a_command_ends() {
    let h = harness();
    let key = "command-wake";
    let parent = start_parent(&h, key, json!({})).await;
    let grant = commands_grant(&h, key, &parent);
    let id = start(&h, &grant, "echo building; echo done >&2; exit 2").await;
    ended(&h, key, &id).await;
    // 親が動いている間は起こさず、終わったあとに 1 度だけ起こす。
    end_parent(&h, &parent).await;
    let request = command_wake(&h).await;
    let text = task_of(&request);
    for expected in [
        &format!("<command-id>{id}</command-id>"),
        "<status>exited</status>",
        "<exit-code>2</exit-code>",
        "<output-tail>building\ndone\n</output-tail>",
        "</command-notification>",
    ] {
        assert!(text.contains(expected), "{expected} in {text}");
    }
    let row = h
        .state
        .sessions
        .latest_parent_turn("admin", key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.metadata["turn_origin"], "wake");
    assert_eq!(row.metadata["wake_notices"][0]["kind"], "command");
    assert_eq!(row.metadata["wake_notices"][0]["status"], "exited");
    assert_eq!(row.metadata["wake_notices"][0]["exit_code"], 2);
    // 起こされた turn が受け取ったので、配送済みの印が付く。
    assert!(delivered(&h, key, &id).await);
}

#[tokio::test]
async fn a_connection_restricted_by_its_data_policy_gets_the_status_but_not_the_output() {
    let h = harness_with(|yaml| {
        yaml.replace(
            "local: {driver: openai, auth",
            "local: {driver: openai, data_policy: training_allowed, auth",
        )
    });
    let key = "command-policy";
    let parent = start_parent(&h, key, json!({})).await;
    let grant = commands_grant(&h, key, &parent);
    let id = start(&h, &grant, "echo the-private-output; exit 3").await;
    ended(&h, key, &id).await;
    end_parent(&h, &parent).await;
    let text = task_of(&command_wake(&h).await);
    assert!(
        text.contains(&format!("<command-id>{id}</command-id>")),
        "{text}"
    );
    assert!(text.contains("<status>exited</status>") && text.contains("<exit-code>3</exit-code>"));
    assert!(
        text.contains("<output-note>The output is not included"),
        "{text}"
    );
    assert!(
        !text.contains("the-private-output") && !text.contains("<output-tail>"),
        "{text}"
    );
}

#[tokio::test]
async fn a_result_the_parent_read_or_cancelled_is_not_notified_but_an_unread_one_is() {
    let h = harness();
    let key = "command-read";
    // 10 秒後に正常に終わる親。その間に結果を読む・取り消す。読んだ・取り消した結果は、親の完了で配送済みになる
    // (完了までは配送済みにしない)。
    let parent = start_parent_task(&h, key, "parent-later:10", None, json!({})).await;
    let grant = commands_grant(&h, key, &parent);
    let read = start(&h, &grant, "echo read-me").await;
    let cancelled = start(&h, &grant, "sleep 55").await;
    let unread = start(&h, &grant, "echo unread").await;
    for id in [&read, &unread] {
        ended(&h, key, id).await;
    }
    // 終わったあとに `command_status` で読む。
    let (is_error, status) = call(
        &h,
        &grant,
        "command_status",
        json!({"command_id": read, "wait_seconds": 10}),
    )
    .await;
    assert!(!is_error, "{status}");
    assert_eq!(status["output_tail"], "read-me\n");
    // `cancel_command` で止める。
    let (is_error, stopped) = call(
        &h,
        &grant,
        "cancel_command",
        json!({"command_id": cancelled}),
    )
    .await;
    assert!(!is_error, "{stopped}");
    assert_eq!(stopped["status"], "killed");
    // 親が完了するまで、配送済みにはしない (応答が親に届く保証がないため)。
    for id in [&read, &cancelled] {
        let row = h
            .state
            .sessions
            .get_command("admin", key, id)
            .await
            .unwrap()
            .unwrap();
        assert!(
            row.delivered_at.is_none(),
            "{id} is confirmed only when the parent completes"
        );
    }
    parent.wait_end().await;
    assert!(delivered(&h, key, &read).await);
    assert!(delivered(&h, key, &cancelled).await);
    // 読まれなかった結果だけが、親を起こす。
    let text = task_of(&command_wake(&h).await);
    assert!(
        text.contains(&format!("<command-id>{unread}</command-id>")),
        "{text}"
    );
    assert!(
        !text.contains(&read) && !text.contains(&cancelled),
        "{text}"
    );
    assert!(delivered(&h, key, &unread).await);
}

#[tokio::test]
async fn deleting_the_conversation_stops_its_commands_and_removes_their_rows() {
    let h = harness();
    let key = "command-delete";
    let parent = start_parent(&h, key, json!({})).await;
    let grant = commands_grant(&h, key, &parent);
    let id = start(&h, &grant, "echo kept-until-delete; sleep 55").await;
    let done = start(&h, &grant, "echo finished").await;
    ended(&h, key, &done).await;
    let row = h
        .state
        .sessions
        .get_command("admin", key, &id)
        .await
        .unwrap()
        .unwrap();
    let pid = u32::try_from(row.pgid.unwrap()).unwrap();
    assert!(std::fs::metadata(format!("/proc/{pid}")).is_ok());
    // 親の turn を終えてから、会話を削除する (動いている会話は消せない)。
    end_parent(&h, &parent).await;
    // 終わったコマンドを知らせる自動起床が先に始まると、その間の削除は 409 になる。終わるのを待って消し直す。
    let mut status = StatusCode::CONFLICT;
    for _ in 0..500 {
        let request = Request::builder()
            .method("DELETE")
            .uri(format!("http://localhost/admin/sessions/{key}"))
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1")
            .body(Body::empty())
            .unwrap();
        status = build_router(h.state.clone())
            .oneshot(request)
            .await
            .unwrap()
            .status();
        if status != StatusCode::CONFLICT {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(status, StatusCode::NO_CONTENT);
    // プロセスが止まり、行も、終わった行も、通知も残らない。
    for _ in 0..500 {
        let alive = std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit_once(") ")
                .is_some_and(|(_, rest)| !rest.starts_with('Z'))
        });
        if !alive {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| stat
            .rsplit_once(") ")
            .is_some_and(|(_, rest)| rest.starts_with('Z'))),
        "the command process was stopped"
    );
    for id in [&id, &done] {
        assert!(
            h.state
                .sessions
                .get_command("admin", key, id)
                .await
                .unwrap()
                .is_none()
        );
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        h.state
            .sessions
            .get_command("admin", key, &id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        h.state
            .delegation
            .take_notices("admin", key)
            .commit()
            .is_empty()
    );
    h.state.commands.purge();
}

#[tokio::test]
async fn the_auto_wake_limit_applies_to_commands_too() {
    let h = harness_with(|yaml| {
        yaml.replace("  coding:\n", "  coding:\n    background: {auto_wake: 0}\n")
    });
    let key = "command-limit";
    let parent = start_parent(
        &h,
        key,
        json!({"selection":{"model":"openai/m-fast","toolset":"coding","place":"host"}}),
    )
    .await;
    let grant = commands_grant(&h, key, &parent);
    let id = start(&h, &grant, "echo quiet").await;
    ended(&h, key, &id).await;
    end_parent(&h, &parent).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    // 上限が 0 なら起こさない。通知は残り、次の送信で渡る。
    assert!(
        h.script
            .requests()
            .iter()
            .all(|req| !task_of(req).starts_with("<command-notification>"))
    );
    let notices = h.state.delegation.take_notices("admin", key).commit();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].task_id, id);
}

/// 前の Host が残した行。`minutes` 分前に終わった。
async fn left_behind(h: &Harness, key: &str, id: &str, status: &str, minutes: i64) {
    let ended = chrono::Utc::now() - chrono::Duration::minutes(minutes);
    let row = kotoyose_storage::BackgroundCommand {
        id: id.into(),
        owner: "admin".into(),
        conversation_key: key.into(),
        label: Some("Final checks".into()),
        command: "make check".into(),
        place: "local".into(),
        cwd: "/srv/work".into(),
        status: status.into(),
        exit_code: None,
        signal: None,
        started_at: ended,
        ended_at: Some(ended),
        delivered_at: None,
        output_tail: Some("3614 ok\n".into()),
        output_bytes: 8,
        truncated: false,
        pgid: None,
        proc_token: None,
        host: None,
        stopped_by: None,
    };
    h.state.sessions.insert_command(&row).await.unwrap();
}

/// 起動時と同じ順で回復する。
async fn restart(h: &Harness) {
    kotoyose_server::commands::recover(&h.state).await;
    kotoyose_server::delegation::recover(h.state.clone()).await;
}

fn command_wakes(h: &Harness) -> usize {
    h.script
        .requests()
        .iter()
        .filter(|req| task_of(req).starts_with("<command-notification>"))
        .count()
}

#[tokio::test]
async fn a_restart_wakes_the_conversation_of_a_command_it_cut_off() {
    let h = harness();
    let key = "restart-lost";
    let parent = start_parent(&h, key, json!({})).await;
    end_parent(&h, &parent).await;
    // 2 本あっても、起こすのは 1 度だけ。
    left_behind(&h, key, "cmd_00000000000000e1", "lost", 1).await;
    left_behind(&h, key, "cmd_00000000000000e2", "exited", 1).await;
    restart(&h).await;
    let text = task_of(&command_wake(&h).await).to_owned();
    for expected in [
        "<command-id>cmd_00000000000000e1</command-id>",
        "<command-id>cmd_00000000000000e2</command-id>",
        "<status>lost</status>",
        "This command was cut off before it finished",
        "<output-tail>3614 ok\n</output-tail>",
    ] {
        assert!(text.contains(expected), "{expected} in {text}");
    }
    assert!(delivered(&h, key, "cmd_00000000000000e1").await);
    // 渡したあとの再起動では、もう起こさない。
    restart(&h).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(command_wakes(&h), 1);
}

#[tokio::test]
async fn a_restart_leaves_old_and_stopped_commands_to_the_next_message() {
    let h = harness();
    let mut keys = Vec::new();
    for (key, status, minutes) in [("old", "lost", 90), ("stopped", "killed", 1)] {
        let parent = start_parent(&h, key, json!({})).await;
        end_parent(&h, &parent).await;
        left_behind(&h, key, &format!("cmd_{key}"), status, minutes).await;
        keys.push(key);
    }
    restart(&h).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(command_wakes(&h), 0);
    for key in keys {
        assert_eq!(
            h.state.delegation.take_notices("admin", key).commit().len(),
            1
        );
    }
}

#[tokio::test]
async fn a_restart_does_not_repeat_a_notice_whose_turn_the_owner_stopped() {
    let h = harness();
    for (key, metadata, wakes) in [
        ("owner-stopped", json!({"stop_requested": true}), 0),
        (
            "cut-off",
            json!({"stopped": {"cause": "host_restart", "at": chrono::Utc::now()}, "auto_resume": "skipped"}),
            1,
        ),
    ] {
        let parent = start_parent(&h, key, json!({})).await;
        end_parent(&h, &parent).await;
        let id = format!("cmd_{key}");
        left_behind(&h, key, &id, "lost", 1).await;
        let mut patch = metadata;
        patch["wake_notices"] = json!([{"task_id": id}]);
        h.state
            .sessions
            .merge_interaction_metadata(parent.meta.interaction_id, &patch)
            .await
            .unwrap();
        restart(&h).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(command_wakes(&h), wakes, "{key}");
    }
}
