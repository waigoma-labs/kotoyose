//! `/v1/mcp` の `start_command` / `command_status` / `cancel_command`。権限と cwd の検査、入出力の形、
//! 会話ごとの分離を、実プロセスで確かめる (Linux: `/proc` と bwrap)。承認そのもの (driver が `execute` として毎回尋ねる) は
//! runtime の `reserved_tool_tests` が確かめる。
#![cfg(target_os = "linux")]

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use kotoyose_domain::{
    ApprovalMode, ConfigV2, Surface,
    approval::{ApprovalPolicy, PresetId, TurnApproval},
};
use kotoyose_runtime::{ApprovalRegistry, TurnApprovals};
use kotoyose_server::{
    AdminAuthConfig, AppState, build_router,
    commands::{CommandAccess, Place},
    delegation::GrantSpec,
    turn_start::TurnOrigin,
};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};
use tower::ServiceExt;

const YAML: &str = "
version: 2
connections:
  local: {driver: openai, auth: {kind: local_llm, base_url: 'http://localhost:9'}}
aliases:
  boss: {connection: local, model: m-boss, surface: write}
clients:
  caller: {aliases: [boss], max_surface: write}
";

struct Harness {
    state: Arc<AppState>,
    app: Router,
    workspace: tempfile::TempDir,
    /// コマンドの出力の置き場の親。稼働中の Host の `~/.local/share/kotoyose/commands` は使わない。
    _commands_dir: tempfile::TempDir,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.state.commands.purge();
    }
}

fn harness() -> Harness {
    // 出力は、試験ごとの一時フォルダに置く (既定の置き場は、動いている Host と共有する本物)。
    let commands_dir = tempfile::tempdir().unwrap();
    let state = AppState::with_commands_dir(
        ConfigV2::from_yaml_str(YAML).unwrap(),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
        HashMap::new(),
        commands_dir.path().join("commands"),
    );
    state.set_self_url("0.0.0.0:7777".parse().unwrap());
    Harness {
        app: build_router(state.clone()),
        state,
        workspace: tempfile::tempdir().unwrap(),
        _commands_dir: commands_dir,
    }
}

fn preset(id: PresetId) -> TurnApproval {
    TurnApproval::Policy(ApprovalPolicy::preset(id))
}

impl Harness {
    fn access(&self, approval: TurnApproval) -> CommandAccess {
        CommandAccess {
            cwd: Some(
                self.workspace
                    .path()
                    .canonicalize()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            ),
            place: Place::Local,
            approval,
            gated: true,
            secrets: Vec::new(),
            approvals: Some(Arc::new(TurnApprovals::new(
                Arc::new(ApprovalRegistry::default()),
                "admin",
            ))),
            folder: None,
        }
    }

    /// driver が `command` を許したことにする (承認の札を残す)。
    fn approve(&self, token: &str, command: &str, cwd: Option<&str>) {
        let grant = self.state.delegation.caller_for_token(token).unwrap();
        grant
            .commands()
            .unwrap()
            .approvals
            .as_ref()
            .unwrap()
            .record_command("call", command, cwd);
    }

    /// bwrap が無い Host (CI など) では、隔離の要る会話のコマンドは、承認の札があっても動かない。
    async fn refused_without_a_sandbox(&self, token: &str) {
        self.approve(token, "touch ran", None);
        let (is_error, message) = self
            .call(token, "start_command", json!({"command": "touch ran"}))
            .await;
        assert!(is_error);
        assert!(
            message.as_str().unwrap().contains("bwrap is not available"),
            "{message}"
        );
        assert!(!self.workspace.path().join("ran").exists());
    }

    /// 会話 `key` の親 turn の grant のトークン。`access` が無ければコマンドの権限を足さない。
    fn grant(&self, key: &str, access: Option<CommandAccess>) -> String {
        let grant = self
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
        if let Some(access) = access {
            assert!(grant.allow_commands(access));
        }
        grant.token.clone()
    }

    async fn rpc(&self, token: &str, body: Value) -> Value {
        let request = Request::builder()
            .method("POST")
            .uri("http://127.0.0.1:7777/v1/mcp")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// `(isError, 結果の本文 (JSON なら JSON、そうでなければ文字列))`。
    async fn call(&self, token: &str, name: &str, arguments: Value) -> (bool, Value) {
        let body = self
            .rpc(
                token,
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}),
            )
            .await;
        let result = &body["result"];
        let text = result["content"][0]["text"].as_str().expect("text content");
        (
            result["isError"].as_bool().expect("isError"),
            serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
        )
    }

    /// 管理者の API。`csrf` なら、Console が付ける印 (origin と `x-kotoyose-admin`) を付ける。
    async fn admin(&self, method: &str, path: &str, csrf: bool) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("http://localhost{path}"));
        if csrf {
            request = request
                .header("origin", "http://localhost")
                .header("x-kotoyose-admin", "1");
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn start(&self, token: &str, arguments: Value) -> Value {
        let (is_error, value) = self.call(token, "start_command", arguments).await;
        assert!(!is_error, "{value}");
        value
    }

    /// 終わるまで待った状態。
    async fn finished(&self, token: &str, id: &str) -> Value {
        let (is_error, value) = self
            .call(
                token,
                "command_status",
                json!({"command_id": id, "wait_seconds": 20}),
            )
            .await;
        assert!(!is_error, "{value}");
        assert_ne!(value["status"], "running", "{value}");
        value
    }
}

fn bwrap() -> bool {
    kotoyose_runtime::isolation::bwrap_available()
}

async fn alive_pid(file: &Path) -> u32 {
    let until = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(file)
            && let Ok(pid) = text.trim().parse()
        {
            return pid;
        }
        assert!(std::time::Instant::now() < until, "no pid");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn is_alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| !rest.starts_with('Z'))
    })
}

#[tokio::test]
async fn tools_list_publishes_the_three_command_tools_after_the_delegation_tools() {
    let h = harness();
    let token = h.grant("c", Some(h.access(preset(PresetId::Full))));
    let body = h
        .rpc(
            &token,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        )
        .await;
    let names: Vec<&str> = body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "list_agents",
            "ask_agent",
            "start_agent",
            "agent_status",
            "cancel_agent",
            "start_command",
            "command_status",
            "cancel_command",
            "rename_conversation",
            "read_memo",
            "update_memo"
        ]
    );
    for tool in body["result"]["tools"].as_array().unwrap() {
        assert!(tool["inputSchema"].is_object());
        assert!(!tool["description"].as_str().unwrap().is_empty());
    }
}

#[tokio::test]
async fn start_status_and_cancel_have_the_documented_shapes() {
    let h = harness();
    let token = h.grant("c", Some(h.access(preset(PresetId::Full))));
    let cwd = h.workspace.path().canonicalize().unwrap();

    let started = h
        .start(
            &token,
            json!({"command": "echo building; echo warn >&2; exit 2", "label": "build"}),
        )
        .await;
    assert_eq!(started["status"], "running");
    assert_eq!(started["label"], "build");
    assert_eq!(started["place"], "local");
    assert_eq!(started["cwd"], cwd.to_string_lossy().as_ref());
    assert_eq!(started["timeout_minutes"], 60);
    assert!(started["command_id"].as_str().unwrap().starts_with("cmd_"));
    assert!(started["started_at"].is_string());
    assert_eq!(started["ended_at"], Value::Null);
    let id = started["command_id"].as_str().unwrap();

    let done = h.finished(&token, id).await;
    assert_eq!(done["status"], "exited");
    assert_eq!(done["exit_code"], 2);
    assert_eq!(done["output_tail"], "building\nwarn\n");
    assert_eq!(done["output_bytes"], 14);
    assert_eq!(done["truncated"], false);
    assert!(done["ended_at"].is_string());

    // command_id を省くと一覧 (出力の末尾は付けない)。
    let (is_error, list) = h.call(&token, "command_status", json!({})).await;
    assert!(!is_error);
    assert_eq!(list["commands"].as_array().unwrap().len(), 1);
    assert_eq!(list["commands"][0]["command_id"], id);
    assert!(list["commands"][0].get("output_tail").is_none());

    // tail_bytes で末尾だけ。
    let (_, tail) = h
        .call(
            &token,
            "command_status",
            json!({"command_id": id, "tail_bytes": 5}),
        )
        .await;
    assert_eq!(tail["output_tail"], "warn\n");

    // 取消。実行中のものは killed、終わったものは状態のまま。
    let running = h
        .start(&token, json!({"command": "sleep 55", "timeout_minutes": 1}))
        .await;
    assert_eq!(running["timeout_minutes"], 1);
    let rid = running["command_id"].as_str().unwrap();
    let (is_error, cancelled) = h
        .call(&token, "cancel_command", json!({"command_id": rid}))
        .await;
    assert!(!is_error, "{cancelled}");
    assert_eq!(cancelled["status"], "killed");
    assert_eq!(cancelled["exit_code"], Value::Null);
    let (_, again) = h
        .call(&token, "cancel_command", json!({"command_id": id}))
        .await;
    assert_eq!(again["status"], "exited");
}

#[tokio::test]
async fn read_only_and_edit_auto_never_run_commands() {
    let h = harness();
    for (id, approval) in [
        ("read-only", preset(PresetId::ReadOnly)),
        ("edit-auto", preset(PresetId::EditAuto)),
        (
            "legacy-write-auto",
            TurnApproval::Legacy {
                surface: Surface::Write,
                approval: ApprovalMode::Auto,
            },
        ),
    ] {
        let token = h.grant(id, Some(h.access(approval)));
        let (is_error, message) = h
            .call(&token, "start_command", json!({"command": "touch ran"}))
            .await;
        assert!(is_error, "{id}");
        assert_eq!(
            message, "The approval policy of this conversation does not allow running commands",
            "{id}"
        );
    }
    assert_eq!(h.state.commands.running(), 0);
    assert!(!h.workspace.path().join("ran").exists());
    // 動かせる方針は、サーバーでは断らない。毎回尋ねる方針 (ask-all・edit-auto-ask) は承認の札が要る。
    for (id, approval, asks) in [
        ("ask-all", preset(PresetId::AskAll), true),
        ("edit-auto-ask", preset(PresetId::EditAutoAsk), true),
        ("auto", preset(PresetId::Auto), false),
        ("full", preset(PresetId::Full), false),
    ] {
        let token = h.grant(id, Some(h.access(approval)));
        if asks {
            h.approve(&token, "echo ok", None);
        }
        let (is_error, started) = h
            .call(
                &token,
                "start_command",
                json!({"command": "echo ok", "label": id}),
            )
            .await;
        if asks && !bwrap() {
            assert!(
                is_error && started.as_str().unwrap().contains("bwrap"),
                "{id}: {started}"
            );
            continue;
        }
        assert!(!is_error, "{id}: {started}");
        h.finished(&token, started["command_id"].as_str().unwrap())
            .await;
    }
}

/// 利用者の確認を経る方針では、driver が許したコマンドの札が無ければ起動しない。
#[tokio::test]
async fn an_asking_policy_needs_the_ticket_the_driver_leaves_when_it_approves() {
    let h = harness();
    let token = h.grant("c", Some(h.access(preset(PresetId::EditAutoAsk))));
    if !bwrap() {
        return h.refused_without_a_sandbox(&token).await;
    }
    // 承認の形跡が無い (driver を通っていない呼び出し) 。
    let (is_error, message) = h
        .call(&token, "start_command", json!({"command": "touch ran"}))
        .await;
    assert!(is_error);
    assert!(
        message.as_str().unwrap().contains("was not approved"),
        "{message}"
    );
    // 別のコマンドの承認では動かない。
    h.approve(&token, "echo approved", None);
    let (is_error, message) = h
        .call(&token, "start_command", json!({"command": "touch ran"}))
        .await;
    assert!(is_error);
    assert!(message.as_str().unwrap().contains("was not approved"));
    assert!(!h.workspace.path().join("ran").exists());
    // 承認したコマンドは動き、札は 1 度で使い切る。
    let started = h.start(&token, json!({"command": "echo approved"})).await;
    h.finished(&token, started["command_id"].as_str().unwrap())
        .await;
    let (is_error, _) = h
        .call(&token, "start_command", json!({"command": "echo approved"}))
        .await;
    assert!(is_error, "the ticket is one-time");
    // 上限などで起動できなかったときは札を戻す (承認を取り直さずに再試行できる)。
    h.approve(&token, "sleep 55", None);
    // 持ち主の上限 (8) まで、別々の会話で埋める。
    for key in ["busy0", "busy1", "busy2", "busy3"] {
        let full = h.grant(key, Some(h.access(preset(PresetId::Full))));
        for _ in 0..2 {
            h.start(&full, json!({"command": "sleep 55"})).await;
        }
    }
    let (is_error, message) = h
        .call(&token, "start_command", json!({"command": "sleep 55"}))
        .await;
    assert!(
        is_error && message.as_str().unwrap().contains("account"),
        "{message}"
    );
    h.state.commands.stop_all();
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while h.state.commands.running() > 0 {
        assert!(std::time::Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h.start(&token, json!({"command": "sleep 55"})).await;
}

/// 札は命令と cwd (渡されたままの文字列) の組。別の cwd では使えず、起動できなかったときは戻る。
#[tokio::test]
async fn the_ticket_is_bound_to_the_cwd_and_given_back_when_the_start_is_refused() {
    let h = harness();
    std::fs::create_dir(h.workspace.path().join("sub")).unwrap();
    std::fs::create_dir(h.workspace.path().join("other")).unwrap();
    let token = h.grant("c", Some(h.access(preset(PresetId::AskAll))));
    if !bwrap() {
        return h.refused_without_a_sandbox(&token).await;
    }
    h.approve(&token, "echo hi", Some("sub"));
    for arguments in [
        json!({"command": "echo hi"}),
        json!({"command": "echo hi", "cwd": "other"}),
        json!({"command": "echo hi", "cwd": "./sub"}),
    ] {
        let (is_error, message) = h.call(&token, "start_command", arguments).await;
        assert!(is_error);
        assert!(
            message.as_str().unwrap().contains("was not approved"),
            "{message}"
        );
    }
    // 通常の更新が作業の終わりを待っている間は、新しいコマンドを始めず、札も使わない。
    h.state.work.set_update_waiting(true);
    let (is_error, message) = h
        .call(
            &token,
            "start_command",
            json!({"command": "echo hi", "cwd": "sub"}),
        )
        .await;
    assert!(is_error);
    assert!(
        message
            .as_str()
            .unwrap()
            .contains("waiting to apply a Host update"),
        "{message}"
    );
    h.state.work.set_update_waiting(false);
    let started = h
        .start(&token, json!({"command": "echo hi", "cwd": "sub"}))
        .await;
    h.finished(&token, started["command_id"].as_str().unwrap())
        .await;
}

/// Host の再起動より前に終わった行 (台帳に無い) も、`command_status` で引ける。`Unknown command_id` にならない。
#[tokio::test]
async fn a_row_from_before_a_restart_is_still_read_through_the_tools() {
    let h = harness();
    let token = h.grant("c", Some(h.access(preset(PresetId::Full))));
    let row = |id: &str, key: &str, status: &str| kotoyose_storage::BackgroundCommand {
        id: id.into(),
        owner: "admin".into(),
        conversation_key: key.into(),
        label: Some("old build".into()),
        command: "make".into(),
        place: "local".into(),
        cwd: "/work".into(),
        status: status.into(),
        exit_code: (status == "exited").then_some(7),
        signal: None,
        started_at: chrono::Utc::now() - chrono::Duration::minutes(5),
        ended_at: Some(chrono::Utc::now() - chrono::Duration::minutes(4)),
        delivered_at: None,
        output_tail: Some("line 1\nline 2\nthe end\n".into()),
        output_bytes: 23,
        truncated: false,
        pgid: None,
        proc_token: None,
        host: None,
        stopped_by: None,
    };
    let sessions = &h.state.sessions;
    sessions
        .insert_command(&row("cmd_000000000000aa01", "c", "exited"))
        .await
        .unwrap();
    sessions
        .insert_command(&row("cmd_000000000000aa02", "c", "lost"))
        .await
        .unwrap();
    sessions
        .insert_command(&row("cmd_000000000000aa03", "other", "exited"))
        .await
        .unwrap();
    // 1 本の状態: 終了コード・末尾 (要求した長さまで)・ラベル。
    let (is_error, status) = h
        .call(
            &token,
            "command_status",
            json!({"command_id": "cmd_000000000000aa01", "tail_bytes": 8}),
        )
        .await;
    assert!(!is_error, "{status}");
    assert_eq!(status["status"], "exited");
    assert_eq!(status["exit_code"], 7);
    assert_eq!(status["label"], "old build");
    assert_eq!(status["output_tail"], "the end\n");
    // 一覧には、この会話の行だけが並ぶ。
    let (_, list) = h.call(&token, "command_status", json!({})).await;
    let ids: Vec<_> = list["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["command_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, vec!["cmd_000000000000aa01", "cmd_000000000000aa02"]);
    // 取消は、終わっているものの状態をそのまま返す。別の会話の行は引けない。
    let (is_error, again) = h
        .call(
            &token,
            "cancel_command",
            json!({"command_id": "cmd_000000000000aa02"}),
        )
        .await;
    assert!(!is_error, "{again}");
    assert_eq!(again["status"], "lost");
    let (is_error, message) = h
        .call(
            &token,
            "command_status",
            json!({"command_id": "cmd_000000000000aa03"}),
        )
        .await;
    assert!(is_error && message.as_str().unwrap().contains("Unknown command_id"));
    // 読んだ行は配送済みになる (親の turn が無い grant は、その場で既読にする)。
    let read = sessions
        .get_command("admin", "c", "cmd_000000000000aa01")
        .await
        .unwrap()
        .unwrap();
    assert!(read.delivered_at.is_some());
}

/// ticket が要らない方針 (Full・provider の自動モード・確認なしの許可) では、札を求めない。
#[tokio::test]
async fn full_access_needs_no_ticket_and_runs_on_the_host() {
    let h = harness();
    let token = h.grant("c", Some(h.access(preset(PresetId::Full))));
    let started = h.start(&token, json!({"command": "echo free"})).await;
    assert_eq!(started["place"], "local");
    let done = h
        .finished(&token, started["command_id"].as_str().unwrap())
        .await;
    assert_eq!(done["output_tail"], "free\n");
}

/// 上限が Full 未満の turn は、親が隔離でなくても sandbox の中で動かす。
#[tokio::test]
async fn below_full_access_commands_run_in_the_sandbox_even_on_a_local_turn() {
    let h = harness();
    let root = h.workspace.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("sub")).unwrap();
    let token = h.grant("c", Some(h.access(preset(PresetId::AskAll))));
    h.approve(
        &token,
        "pwd; ls -d \"$HOME\"/.ssh 2>/dev/null | wc -l; touch made",
        Some("sub"),
    );
    let (is_error, started) = h
        .call(
            &token,
            "start_command",
            json!({"command": "pwd; ls -d \"$HOME\"/.ssh 2>/dev/null | wc -l; touch made", "cwd": "sub"}),
        )
        .await;
    if !bwrap() {
        // sandbox を使えない Host では、黙って Host で動かさずに分かる文で断る。
        assert!(is_error);
        assert!(started.as_str().unwrap().contains("sandbox"), "{started}");
        assert!(started.as_str().unwrap().contains("bwrap is not available"));
        return;
    }
    assert!(!is_error, "{started}");
    assert_eq!(started["place"], "isolated");
    let done = h
        .finished(&token, started["command_id"].as_str().unwrap())
        .await;
    assert_eq!(
        done["output_tail"],
        format!("{}\n0\n", root.join("sub").display())
    );
    assert!(root.join("sub/made").exists());
}

#[tokio::test]
async fn tools_list_hides_start_command_when_it_cannot_run() {
    let h = harness();
    let names = |body: &Value| -> Vec<String> {
        body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    };
    // 道具の検索なしで最初から見せる道具 (`_meta` の `anthropic/alwaysLoad`)。
    let preloaded = |body: &Value| -> Vec<String> {
        body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|tool| tool["_meta"]["anthropic/alwaysLoad"] == true)
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let body = |token: String| {
        let h = &h;
        async move {
            h.rpc(
                &token,
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            )
            .await
        }
    };
    let list = |token: String| async move { names(&body(token).await) };
    // 動かせる: 11 個 (判断役が無い設定では、承認への答えの 2 つは並べない)。
    let ok = body(h.grant("ok", Some(h.access(preset(PresetId::AskAll))))).await;
    assert!(names(&ok).contains(&"start_command".to_owned()));
    assert_eq!(preloaded(&ok), ["start_command", "command_status"]);
    // read-only / edit-auto・承認を取れない driver (Codex)・つながっていない Child・権限なし: start_command だけ出さない。
    let mut codex = h.access(preset(PresetId::Full));
    codex.gated = false;
    let mut child = h.access(preset(PresetId::Full));
    child.place = Place::Child("laptop".into());
    let mut no_folder = h.access(preset(PresetId::Full));
    no_folder.cwd = None;
    for (label, token) in [
        (
            "read-only",
            h.grant("a", Some(h.access(preset(PresetId::ReadOnly)))),
        ),
        (
            "edit-auto",
            h.grant("b", Some(h.access(preset(PresetId::EditAuto)))),
        ),
        ("codex", h.grant("c", Some(codex))),
        ("child", h.grant("d", Some(child))),
        ("no access", h.grant("e", None)),
        ("no folder", h.grant("f", Some(no_folder))),
    ] {
        assert!(preloaded(&body(token.clone()).await).is_empty(), "{label}");
        let names = list(token).await;
        assert_eq!(names.len(), 10, "{label}: {names:?}");
        assert!(!names.contains(&"start_command".to_owned()), "{label}");
        assert!(names.contains(&"command_status".to_owned()), "{label}");
        assert!(names.contains(&"cancel_command".to_owned()), "{label}");
    }
}

#[tokio::test]
async fn it_refuses_without_a_conversation_a_gate_a_folder_or_a_local_place() {
    let h = harness();
    // コマンドの権限が無い grant。
    let bare = h.grant("bare", None);
    let (is_error, message) = h
        .call(&bare, "start_command", json!({"command": "echo"}))
        .await;
    assert!(is_error);
    assert_eq!(message, "This conversation cannot run commands");
    // 承認を呼ぶ前に取れない driver (Codex など)。
    let mut access = h.access(preset(PresetId::Full));
    access.gated = false;
    let ungated = h.grant("ungated", Some(access));
    let (is_error, message) = h
        .call(&ungated, "start_command", json!({"command": "echo"}))
        .await;
    assert!(is_error);
    assert!(
        message
            .as_str()
            .unwrap()
            .contains("cannot ask for approval")
    );
    // 作業フォルダが無い。
    let mut access = h.access(preset(PresetId::Full));
    access.cwd = None;
    let no_folder = h.grant("no-folder", Some(access));
    let (is_error, message) = h
        .call(&no_folder, "start_command", json!({"command": "echo"}))
        .await;
    assert!(is_error);
    assert!(message.as_str().unwrap().contains("no working folder"));
    // Child につながっていない。台帳に枠を残さずに断る (Child の試験は `background_commands_child.rs`)。
    let mut access = h.access(preset(PresetId::Full));
    access.place = Place::Child("laptop".into());
    let child = h.grant("child", Some(access));
    let (is_error, message) = h
        .call(&child, "start_command", json!({"command": "echo"}))
        .await;
    assert!(is_error);
    assert_eq!(
        message,
        "Could not start the command: The Child 'laptop' is not connected"
    );
    assert_eq!(h.state.commands.running(), 0);
}

#[tokio::test]
async fn api_keys_cannot_run_commands() {
    let h = harness();
    let key = h
        .state
        .api_keys
        .create("key", Some("caller"))
        .await
        .unwrap()
        .1;
    for (name, arguments) in [
        ("start_command", json!({"command": "echo"})),
        ("command_status", json!({})),
        ("cancel_command", json!({"command_id": "cmd_x"})),
    ] {
        let request = Request::builder()
            .method("POST")
            .uri("http://127.0.0.1:7777/v1/mcp")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {key}"))
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}})
                    .to_string(),
            ))
            .unwrap();
        let response = h.app.clone().oneshot(request).await.unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["result"]["isError"], true, "{name}");
        assert_eq!(
            body["result"]["content"][0]["text"],
            "Commands run inside a conversation; an API key has none",
            "{name}"
        );
    }
}

#[tokio::test]
async fn cwd_outside_the_working_folder_is_refused() {
    let h = harness();
    let root = h.workspace.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("link")).unwrap();
    let token = h.grant("c", Some(h.access(preset(PresetId::Full))));

    // 内側 (相対・絶対) は動く。
    for (cwd, expected) in [
        ("sub", root.join("sub")),
        (root.join("sub").to_str().unwrap(), root.join("sub")),
    ] {
        let started = h.start(&token, json!({"command": "pwd", "cwd": cwd})).await;
        let done = h
            .finished(&token, started["command_id"].as_str().unwrap())
            .await;
        assert_eq!(
            done["output_tail"],
            format!("{}\n", expected.display()),
            "{cwd}"
        );
    }
    // 外へ出るものは断り、何も起動しない。
    for cwd in [
        "..",
        "sub/../..",
        "/",
        "/tmp",
        outside.path().to_str().unwrap(),
        "link",
        "missing",
    ] {
        let (is_error, message) = h
            .call(
                &token,
                "start_command",
                json!({"command": "touch escaped", "cwd": cwd}),
            )
            .await;
        assert!(is_error, "{cwd}");
        assert!(
            message
                .as_str()
                .unwrap()
                .contains("inside the conversation's working folder"),
            "{cwd}: {message}"
        );
    }
    assert!(!outside.path().join("escaped").exists());
    assert!(!root.join("escaped").exists());
    assert_eq!(h.state.commands.running(), 0);
}

#[tokio::test]
async fn commands_are_visible_only_to_their_own_conversation() {
    let h = harness();
    let mine = h.grant("mine", Some(h.access(preset(PresetId::Full))));
    let theirs = h.grant("theirs", Some(h.access(preset(PresetId::Full))));
    let started = h.start(&mine, json!({"command": "echo secret-ish"})).await;
    let id = started["command_id"].as_str().unwrap();
    h.finished(&mine, id).await;
    // 同じ会話の次の turn (別の grant) からは見える。
    let next = h.grant("mine", Some(h.access(preset(PresetId::Full))));
    let (_, seen) = h
        .call(&next, "command_status", json!({"command_id": id}))
        .await;
    assert_eq!(seen["status"], "exited");
    // 別の会話からは見えず、取り消せない。
    for (name, arguments) in [
        ("command_status", json!({"command_id": id})),
        ("cancel_command", json!({"command_id": id})),
    ] {
        let (is_error, message) = h.call(&theirs, name, arguments).await;
        assert!(is_error, "{name}");
        assert!(
            message.as_str().unwrap().starts_with("Unknown command_id"),
            "{name}"
        );
    }
    let (_, list) = h.call(&theirs, "command_status", json!({})).await;
    assert_eq!(list["commands"], json!([]));
}

#[tokio::test]
async fn limits_apply_through_the_tools() {
    let h = harness();
    let token = h.grant("c", Some(h.access(preset(PresetId::Full))));
    // 実行時間の範囲。
    for minutes in [0, 1441] {
        let (is_error, message) = h
            .call(
                &token,
                "start_command",
                json!({"command": "echo", "timeout_minutes": minutes}),
            )
            .await;
        assert!(is_error, "{minutes}");
        assert!(
            message.as_str().unwrap().contains("between 1 and 1440"),
            "{message}"
        );
    }
    // 1 会話 4 本。
    let mut ids = Vec::new();
    for _ in 0..4 {
        ids.push(h.start(&token, json!({"command": "sleep 55"})).await["command_id"].clone());
    }
    let (is_error, message) = h
        .call(&token, "start_command", json!({"command": "echo"}))
        .await;
    assert!(is_error);
    assert!(
        message
            .as_str()
            .unwrap()
            .contains("already has 4 commands running")
    );
    // 取り消すと空く。
    for id in ids {
        let (_, cancelled) = h
            .call(&token, "cancel_command", json!({"command_id": id}))
            .await;
        assert_eq!(cancelled["status"], "killed");
    }
    h.start(&token, json!({"command": "echo again"})).await;
}

#[tokio::test]
async fn cancel_and_drain_leave_no_process_behind() {
    let h = harness();
    let token = h.grant("c", Some(h.access(preset(PresetId::Full))));
    let root = h.workspace.path().canonicalize().unwrap();

    // 取消。
    let started = h
        .start(
            &token,
            json!({"command": "sleep 55 & echo $! > one; sleep 55"}),
        )
        .await;
    let one = alive_pid(&root.join("one")).await;
    assert!(is_alive(one));
    h.call(
        &token,
        "cancel_command",
        json!({"command_id": started["command_id"]}),
    )
    .await;
    wait_gone(one).await;

    // drain (Host の更新)。
    let started = h
        .start(&token, json!({"command": "sleep 55 & echo $! > two; wait"}))
        .await;
    let two = alive_pid(&root.join("two")).await;
    h.state.work.drain(true);
    let done = h
        .finished(&token, started["command_id"].as_str().unwrap())
        .await;
    assert_eq!(done["status"], "lost");
    wait_gone(two).await;
    // drain 中は新しく始めない。
    let (is_error, message) = h
        .call(&token, "start_command", json!({"command": "echo"}))
        .await;
    assert!(is_error);
    assert!(message.as_str().unwrap().contains("restarting"));
}

async fn wait_gone(pid: u32) {
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while is_alive(pid) {
        assert!(
            std::time::Instant::now() < until,
            "process {pid} is still alive"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 親 turn の準備が grant に足すコマンドの権限 (driver・作業フォルダ・場所・承認の方針)。
mod turn_wiring {
    use super::*;
    use async_trait::async_trait;
    use kotoyose_domain::{McpServer, TurnEvent};
    use kotoyose_runtime::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
    use std::sync::Mutex;

    /// 受け取った turn の依頼を記録して、すぐ終わる driver。
    #[derive(Default)]
    struct Recorder(Mutex<Vec<TurnRequest>>);

    #[async_trait]
    impl AgentDriver for Recorder {
        async fn run_turn(&self, request: TurnRequest) -> Result<TurnStream, RuntimeError> {
            self.0.lock().unwrap().push(request);
            Ok(Box::pin(async_stream::stream! {
                yield TurnEvent::TextDelta { text: "working".into(), block: None };
                // turn を終わらせない (終わると grant が失効して、試験が確かめられなくなる)。
                futures_util::future::pending::<()>().await;
            }))
        }
    }

    /// 接続 `cli` の driver を `driver` にして、alias `boss` (他へ委譲できる orchestrator) の turn を 1 回動かし、
    /// その grant を返す。
    async fn grant_of(
        driver: &str,
        on: &str,
        cwd: &Path,
    ) -> Arc<kotoyose_server::delegation::Grant> {
        let yaml = format!(
            "
version: 2
connections:
  cli: {{driver: {driver}{on}, auth: {{kind: subscription}}}}
aliases:
  boss: {{connection: cli, model: m-boss, surface: write, cwd: '{cwd}', delegates: [worker]}}
  worker: {{connection: cli, model: m-worker, surface: write}}
",
            cwd = cwd.display()
        );
        let recorder = Arc::new(Recorder::default());
        let drivers: HashMap<String, Arc<dyn AgentDriver>> =
            HashMap::from([("cli".into(), recorder.clone() as Arc<dyn AgentDriver>)]);
        let commands_dir = tempfile::tempdir().unwrap();
        let state = AppState::with_commands_dir(
            ConfigV2::from_yaml_str(&yaml).unwrap(),
            None,
            StoragePool::memory(),
            AdminAuthConfig::new("admin", None),
            None,
            drivers,
            commands_dir.path().join("commands"),
        );
        state.set_self_url("0.0.0.0:7777".parse().unwrap());
        let app = build_router(state.clone());
        let request = Request::builder()
            .method("POST")
            .uri("http://localhost/admin/chat/completions")
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1")
            .header("content-type", "application/json")
            .header("x-kotoyose-detach", "1")
            .header("x-conversation-key", "wired")
            .body(Body::from(
                json!({"model":"boss","stream":true,"messages":[{"role":"user","content":"hi"}]})
                    .to_string(),
            ))
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let seen = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(request) = recorder.0.lock().unwrap().pop() {
                    return request;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the driver was called");
        let McpServer::Http { headers, .. } = &seen.mcps["kotoyose"] else {
            panic!("http expected");
        };
        let token = headers["Authorization"].strip_prefix("Bearer ").unwrap();
        state
            .delegation
            .caller_for_token(token)
            .expect("a live grant")
    }

    #[tokio::test]
    async fn a_claude_turn_gets_its_folder_place_and_approval_and_can_ask_first() {
        let cwd = tempfile::tempdir().unwrap();
        let grant = grant_of("claude", "", cwd.path()).await;
        let access = grant.commands().expect("commands are wired");
        assert_eq!(
            access.cwd.as_deref(),
            Some(cwd.path().canonicalize().unwrap().to_str().unwrap())
        );
        assert_eq!(access.place, Place::Local);
        assert!(access.gated, "Claude asks before it calls the tool");
        assert_eq!(access.approval.ceiling(), Surface::Write);
        assert!(
            access
                .secrets
                .iter()
                .any(|secret| secret.starts_with("kyd_")),
            "the grant token is redacted from command output too"
        );
    }

    #[tokio::test]
    async fn an_isolated_turn_runs_its_commands_isolated() {
        let cwd = tempfile::tempdir().unwrap();
        let grant = grant_of("claude", ", on: isolated", cwd.path()).await;
        assert_eq!(grant.commands().unwrap().place, Place::Isolated);
    }

    #[tokio::test]
    async fn a_codex_turn_cannot_run_commands_because_it_cannot_ask_first() {
        let cwd = tempfile::tempdir().unwrap();
        let grant = grant_of("codex", "", cwd.path()).await;
        assert!(!grant.commands().expect("wired").gated);
    }
}

/// 案内は、`start_command` を `tools/list` に出す会話にだけ添える (出さない会話に使えない道具を勧めない)。
#[tokio::test]
async fn guidance_recommends_start_command_only_where_it_is_offered() {
    let h = harness();
    let hints = |token: String| {
        let h = &h;
        async move {
            let (is_error, list) = h.call(&token, "list_agents", json!({})).await;
            assert!(!is_error, "{list}");
            list["hints"].as_array().unwrap().clone()
        }
    };
    let mut codex = h.access(preset(PresetId::Full));
    codex.gated = false;
    let offered = hints(h.grant("a", Some(h.access(preset(PresetId::Full))))).await;
    let text = offered.last().unwrap().as_str().unwrap();
    assert!(text.contains("start_command instead of your own run_in_background"));
    assert!(text.contains("<command-notification>"));
    assert!(text.contains("Do not sleep"));
    // run_in_background を禁じる文ではない。
    assert!(!text.to_lowercase().contains("never use"));
    for (label, token) in [
        (
            "read-only",
            h.grant("b", Some(h.access(preset(PresetId::ReadOnly)))),
        ),
        ("codex", h.grant("c", Some(codex))),
        ("no access", h.grant("d", None)),
    ] {
        let hints = hints(token).await;
        assert!(
            hints
                .iter()
                .all(|hint| !hint.as_str().unwrap().contains("start_command")),
            "{label}: {hints:?}"
        );
    }
}

#[tokio::test]
async fn the_console_lists_and_cancels_a_conversations_commands() {
    let h = harness();
    let token = h.grant("team:p/t", Some(h.access(preset(PresetId::Full))));
    let finished = h
        .start(
            &token,
            json!({"command": "echo out; exit 3", "label": "build"}),
        )
        .await;
    let finished_id = finished["command_id"].as_str().unwrap();
    h.finished(&token, finished_id).await;
    let long = format!("sleep 55 # {}", "x".repeat(300));
    let running = h
        .start(&token, json!({"command": long, "timeout_minutes": 1}))
        .await;
    let running_id = running["command_id"].as_str().unwrap();
    let other = h.grant("other", Some(h.access(preset(PresetId::Full))));
    h.start(&other, json!({"command": "sleep 55", "timeout_minutes": 1}))
        .await;

    // 会話の一覧に印を出すための数。終わったものは数えない。
    let (_, summary) = h.admin("GET", "/admin/chat/agents", false).await;
    for key in ["team:p/t", "other"] {
        assert_eq!(
            summary["conversations"][key]["commands"], 1,
            "{key}: {summary}"
        );
    }

    // 一覧 (キーの / は %2F)。ほかの会話のものは混ざらず、出力の末尾は付かない。
    let list_path = "/admin/chat/commands/team%3Ap%2Ft";
    let (status, body) = h.admin("GET", list_path, false).await;
    assert_eq!(status, StatusCode::OK);
    let commands = body["commands"].as_array().unwrap();
    assert_eq!(commands.len(), 2);
    let done = commands
        .iter()
        .find(|c| c["command_id"] == finished_id)
        .unwrap();
    assert_eq!(done["status"], "exited");
    assert_eq!(done["exit_code"], 3);
    assert_eq!(done["label"], "build");
    assert!(done["started_at"].is_string() && done["ended_at"].is_string());
    assert!(done.get("elapsed_seconds").is_none());
    let live = commands
        .iter()
        .find(|c| c["command_id"] == running_id)
        .unwrap();
    assert_eq!(live["status"], "running");
    assert_eq!(live["exit_code"], Value::Null);
    assert_eq!(live["ended_at"], Value::Null);
    assert_eq!(live["label"], Value::Null);
    // 命令は短く切る (120 文字 + 省略記号)。
    assert_eq!(live["command"].as_str().unwrap().chars().count(), 121);
    assert!(live["command"].as_str().unwrap().ends_with('…'));
    for command in commands {
        assert!(command.get("output_tail").is_none());
        assert!(command.get("cwd").is_none());
    }

    // Console が一覧を取りに行くかの目印: conversation-agents に、この会話のコマンドの数が載る。
    let (_, agents) = h
        .admin("GET", "/admin/chat/conversation-agents/team:p/t", false)
        .await;
    assert_eq!(agents["commands"], 2);
    let (_, agents) = h
        .admin("GET", "/admin/chat/conversation-agents/nothing", false)
        .await;
    assert_eq!(agents["commands"], 0);

    // 取消は CSRF が要る。ほかの会話・知らない ID は 404。
    let cancel = format!("{list_path}/{running_id}/cancel");
    let (status, _) = h.admin("POST", &cancel, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = h.admin("GET", list_path, false).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = h
        .admin(
            "POST",
            &format!("/admin/chat/commands/other/{running_id}/cancel"),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = h
        .admin("POST", &format!("{list_path}/cmd_nope/cancel"), true)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, cancelled) = h.admin("POST", &cancel, true).await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["status"], "killed");
    assert!(cancelled.get("output_tail").is_none());
    // 終わったものを取り消しても、状態のまま。
    let (status, again) = h
        .admin("POST", &format!("{list_path}/{finished_id}/cancel"), true)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["status"], "exited");
    // ほかの会話の 1 本は止まらない。
    let (_, body) = h.admin("GET", "/admin/chat/commands/other", false).await;
    assert_eq!(body["commands"][0]["status"], "running");

    // 取り消しは agent が読んだ扱いにならない: 通知は残り、killed は起こさない。
    let notices = h
        .state
        .delegation
        .take_notices("admin", "team:p/t")
        .commit();
    let killed = notices
        .iter()
        .find(|notice| notice.task_id == running_id)
        .expect("the cancelled command's notice is kept");
    assert!(!killed.wake);
    // 誰が止めたかが、通知にも表にも、agent が読む状態にも残る。agent が自分で取り消したものには付かない。
    let rendered = kotoyose_server::delegation::render_notices(&notices, true);
    assert!(
        rendered.contains("<stopped-by>user</stopped-by>"),
        "{rendered}"
    );
    assert!(rendered.contains(
        "The user stopped this command from the Console. Do not run it again unless asked."
    ));
    let stored = h
        .state
        .sessions
        .get_command("admin", "team:p/t", running_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (stored.status.as_str(), stored.stopped_by.as_deref()),
        ("killed", Some("user"))
    );
    let (_, status) = h
        .call(&token, "command_status", json!({"command_id": running_id}))
        .await;
    assert_eq!(status["stopped_by"], "user");
    let own = h
        .start(&token, json!({"command": "sleep 55", "timeout_minutes": 1}))
        .await;
    let own_id = own["command_id"].as_str().unwrap();
    let (_, own_cancel) = h
        .call(&token, "cancel_command", json!({"command_id": own_id}))
        .await;
    assert_eq!(own_cancel["status"], "killed");
    assert!(own_cancel.get("stopped_by").is_none());
}

/// 一覧と件数は、実行中と 10 分以内に終わったものだけ (24 時間 「No background agents」が出なくなるのを防ぐ)。
/// 件数は表の行を読まずに数える。
#[tokio::test]
async fn the_list_and_count_keep_only_running_and_recently_ended_commands() {
    let h = harness();
    let row = |id: &str, ended_minutes_ago: Option<i64>| kotoyose_storage::BackgroundCommand {
        id: id.into(),
        owner: "admin".into(),
        conversation_key: "c".into(),
        label: None,
        command: "make".into(),
        place: "local".into(),
        cwd: "/work".into(),
        status: if ended_minutes_ago.is_some() {
            "exited"
        } else {
            "running"
        }
        .into(),
        exit_code: ended_minutes_ago.map(|_| 0),
        signal: None,
        started_at: chrono::Utc::now() - chrono::Duration::minutes(60),
        ended_at: ended_minutes_ago.map(|m| chrono::Utc::now() - chrono::Duration::minutes(m)),
        delivered_at: None,
        output_tail: None,
        output_bytes: 0,
        truncated: false,
        pgid: None,
        proc_token: None,
        host: None,
        stopped_by: None,
    };
    for stored in [
        row("cmd_000000000000bb01", Some(2)),
        row("cmd_000000000000bb02", Some(30)),
        row("cmd_000000000000bb03", Some(600)),
    ] {
        h.state.sessions.insert_command(&stored).await.unwrap();
    }
    let ids = |body: &Value| -> Vec<String> {
        body["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["command_id"].as_str().unwrap().to_owned())
            .collect()
    };
    let (_, body) = h.admin("GET", "/admin/chat/commands/c", false).await;
    assert_eq!(ids(&body), ["cmd_000000000000bb01"]);
    let (_, agents) = h
        .admin("GET", "/admin/chat/conversation-agents/c", false)
        .await;
    assert_eq!(agents["commands"], 1);
    // 台帳に載っている実行中の 1 本は、表にも行があっても 1 本と数える。
    let token = h.grant("c", Some(h.access(preset(PresetId::Full))));
    h.start(&token, json!({"command": "sleep 55", "timeout_minutes": 1}))
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (_, agents) = h
        .admin("GET", "/admin/chat/conversation-agents/c", false)
        .await;
    assert_eq!(agents["commands"], 2);
    let (_, body) = h.admin("GET", "/admin/chat/commands/c", false).await;
    assert_eq!(body["commands"].as_array().unwrap().len(), 2);
}

/// 命令とラベルの秘密値は、一覧に伏せたまま出る。
#[tokio::test]
async fn a_secret_in_a_command_stays_masked_in_the_console_list() {
    let h = harness();
    let secret = "s3cr3t-token-value-xyz";
    let mut access = h.access(preset(PresetId::Full));
    access.secrets = vec![secret.to_owned()];
    let token = h.grant("c", Some(access));
    h.start(
        &token,
        json!({"command": format!("echo {secret}; sleep 55"), "label": format!("deploy {secret}"), "timeout_minutes": 1}),
    )
    .await;
    let (status, body) = h.admin("GET", "/admin/chat/commands/c", false).await;
    assert_eq!(status, StatusCode::OK);
    let text = body.to_string();
    assert!(!text.contains(secret), "{text}");
    let command = &body["commands"][0];
    assert!(command["command"].as_str().unwrap().starts_with("echo "));
    assert!(command["label"].as_str().unwrap().starts_with("deploy "));
}
