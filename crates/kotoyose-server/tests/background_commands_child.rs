//! Child の上で動くバックグラウンドのコマンド (v2.6 の 3d-2) の Host 側。実際の Child の代わりに、frame を手で返す偽の
//! Child をつなぎ、開始・出力・終わり・取消・切断・古い Child・承認の規則・Console を確かめる。
//! Child の実行器 (cwd の検査・プロセスツリーの停止・出力の上限) は `child-app` の試験が確かめる。
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use kotoyose_domain::{
    ApprovalDecision, ConfigV2, Surface, TurnEvent,
    approval::{ApprovalPolicy, PresetId, Rule, TurnApproval},
};
use kotoyose_protocol::{
    Frame, TurnStartRequest,
    command::{self, Output},
};
use kotoyose_runtime::{ApprovalRegistry, TurnApprovals};
use kotoyose_server::{
    AdminAuthConfig, AppState, build_router,
    child_hub::ChildHelloInfo,
    commands::{CommandAccess, Place},
    delegation::GrantSpec,
    turn_start::TurnOrigin,
};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::mpsc;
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

/// Child の上の作業フォルダ (Host には無いパス。Host は中身を見ない)。
const CHILD_ROOT: &str = "C:\\work\\repo";

struct Harness {
    state: Arc<AppState>,
    app: Router,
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
        _commands_dir: commands_dir,
    }
}

fn preset(id: PresetId) -> TurnApproval {
    TurnApproval::Policy(ApprovalPolicy::preset(id))
}

/// つながっている偽の Child。Host が送る frame を受け取り、Child の返事は `reply` で手で返す。
struct FakeChild {
    name: String,
    state: Arc<AppState>,
    generation: String,
    frames: mpsc::Receiver<Frame>,
}

impl FakeChild {
    fn connect(h: &Harness, name: &str, features: &[&str]) -> Self {
        let (tx, frames) = mpsc::channel(64);
        let generation = h.state.child_hub.register_child_with_info(
            name,
            tx,
            Some(ChildHelloInfo {
                platform: Some("windows-x64".into()),
                features: features.iter().map(|f| (*f).to_owned()).collect(),
                ..ChildHelloInfo::default()
            }),
        );
        Self {
            name: name.into(),
            state: h.state.clone(),
            generation,
            frames,
        }
    }

    fn with_commands(h: &Harness, name: &str) -> Self {
        Self::connect(h, name, &[command::FEATURE])
    }

    /// Host が次に送った frame。
    async fn next(&mut self) -> Frame {
        tokio::time::timeout(Duration::from_secs(10), self.frames.recv())
            .await
            .expect("the Host sent nothing")
            .expect("the link closed")
    }

    async fn next_start(&mut self) -> (u64, command::StartRequest) {
        let frame = self.next().await;
        assert_eq!(frame.kind, command::START, "{frame:?}");
        (frame.stream, serde_json::from_value(frame.payload).unwrap())
    }

    async fn reply(&self, stream: u64, kind: &str, payload: Value) {
        self.state
            .child_hub
            .handle_incoming_frame(
                &self.name,
                Frame {
                    stream,
                    kind: kind.into(),
                    payload,
                },
            )
            .await
            .unwrap();
    }

    async fn started(&self, stream: u64) {
        self.reply(
            stream,
            command::STATUS,
            json!({"state":"started","cwd":CHILD_ROOT,"shell":"powershell"}),
        )
        .await;
    }

    async fn output(&self, stream: u64, bytes: &[u8]) {
        self.reply(
            stream,
            command::OUTPUT,
            serde_json::to_value(Output::new(bytes)).unwrap(),
        )
        .await;
    }

    async fn exit(&self, stream: u64, exit: Value) {
        self.reply(stream, command::EXIT, exit).await;
    }

    /// 切れたことにする (Host の接続の後始末と同じ)。
    fn disconnect(&self) {
        self.state
            .child_hub
            .disconnect(&self.name, &self.generation);
    }
}

impl Harness {
    fn access(&self, approval: TurnApproval) -> CommandAccess {
        CommandAccess {
            cwd: Some(CHILD_ROOT.into()),
            place: Place::Child("laptop".into()),
            approval,
            gated: true,
            secrets: vec!["sk-child-secret".into()],
            approvals: Some(Arc::new(TurnApprovals::new(
                Arc::new(ApprovalRegistry::default()),
                "admin",
            ))),
            folder: None,
        }
    }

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

    async fn tool_names(&self, token: &str) -> Vec<String> {
        let body = self
            .rpc(token, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
            .await;
        body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn status(&self, token: &str, id: &str, wait: u64) -> Value {
        let (is_error, value) = self
            .call(
                token,
                "command_status",
                json!({"command_id": id, "wait_seconds": wait}),
            )
            .await;
        assert!(!is_error, "{value}");
        value
    }

    /// 実行中の数が `n` になるまで待つ (終わりの通知は、数が減る前に積まれる)。
    async fn until_running(&self, n: usize) {
        for _ in 0..400 {
            if self.state.commands.running() == n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "{} commands are still running",
            self.state.commands.running()
        );
    }

    async fn admin(&self, method: &str, path: &str) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("http://localhost{path}"))
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1")
            .body(Body::empty())
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// `start_command` を呼び、偽の Child が検査して起動した (`command_status`) ことにして、(結果, stream, 受け取った要求) を返す。
    async fn start(
        &self,
        child: &mut FakeChild,
        token: &str,
        arguments: Value,
    ) -> (Value, u64, command::StartRequest) {
        let (result, (stream, request)) =
            tokio::join!(self.call(token, "start_command", arguments), async {
                let (stream, request) = child.next_start().await;
                child.started(stream).await;
                (stream, request)
            });
        assert!(!result.0, "{}", result.1);
        (result.1, stream, request)
    }
}

#[tokio::test]
async fn a_command_runs_on_the_child_streams_its_output_and_ends_with_a_notice() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));

    let (started, stream, request) = h
        .start(
            &mut child,
            &token,
            json!({"command": "cargo test", "cwd": "crates\\app", "label": "tests", "timeout_minutes": 5}),
        )
        .await;
    // Host が Child へ渡すもの: 命令・作業フォルダ・agent が渡した cwd (そのまま。検査は Child)・Host の上限。
    assert_eq!(request.command, "cargo test");
    assert_eq!(request.root, CHILD_ROOT);
    assert_eq!(request.cwd.as_deref(), Some("crates\\app"));
    assert_eq!(request.timeout_seconds, 300);
    assert_eq!(request.output_limit_bytes, 8 * 1024 * 1024);
    assert_eq!(request.command_id, started["command_id"]);
    // 台帳の見え方。
    assert_eq!(started["status"], "running");
    assert_eq!(started["place"], "child:laptop");
    assert_eq!(started["label"], "tests");
    assert_eq!(started["cwd"], format!("{CHILD_ROOT}\\crates\\app"));
    assert_eq!(started["timeout_minutes"], 5);
    let id = started["command_id"].as_str().unwrap().to_owned();
    assert_eq!(h.state.commands.running(), 1);

    // 動いている間の出力は、状態の末尾に見える。秘密は Host の経路で伏せる (Child は伏せない)。
    child.output(stream, b"compiling\n").await;
    child
        .output(stream, "token=sk-child-secret ok\n".as_bytes())
        .await;
    child.output(stream, "日本語\n".as_bytes()).await;
    let live = h.status(&token, &id, 0).await;
    assert_eq!(live["status"], "running");
    let tail = live["output_tail"].as_str().unwrap();
    assert!(tail.starts_with("compiling\n"), "{tail}");
    assert!(!tail.contains("sk-child-secret"), "{tail}");
    assert!(tail.ends_with("日本語\n"), "{tail}");

    // 終わり。終了コードが残り、待っていた状態の読み取りが終わりで返る。
    child
        .exit(
            stream,
            json!({"status":"exited","exit_code":2,"dropped_bytes":0}),
        )
        .await;
    h.until_running(0).await;

    // 通知: 完了で親を起こす対象 (`exited`)。末尾の出力が入る。結果を読む (読んだ印が付く) 前に取り出す。
    let notices = h.state.delegation.take_notices("admin", "conv").commit();
    let notice = notices.iter().find(|n| n.task_id == id).expect("notice");
    assert!(notice.wake);
    let rendered = kotoyose_server::delegation::render_notices(&notices, true);
    assert!(rendered.contains("<command-notification>"), "{rendered}");
    assert!(rendered.contains("compiling"), "{rendered}");
    assert!(!rendered.contains("sk-child-secret"), "{rendered}");

    let done = h.status(&token, &id, 0).await;
    assert_eq!(done["status"], "exited");
    assert_eq!(done["exit_code"], 2);
    assert_eq!(done["truncated"], false);
    assert_eq!(done["place"], "child:laptop");

    // 表にも残る (再起動後の読み取りと同じ経路)。
    let row = h
        .state
        .sessions
        .get_command("admin", "conv", &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.place, "child:laptop");
    assert_eq!((row.status.as_str(), row.exit_code), ("exited", Some(2)));
    // Child のコマンドは Host のプロセスではない: pgid も印も無い (再起動の後に止めようとしない)。
    assert_eq!((row.pgid, row.proc_token.as_deref()), (None, None));
}

#[tokio::test]
async fn the_child_reports_a_timeout_a_signal_and_a_truncated_output() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));

    let (timed, stream, _) = h
        .start(&mut child, &token, json!({"command": "sleep 99"}))
        .await;
    child.output(stream, b"partial").await;
    child
        .exit(stream, json!({"status":"timeout","dropped_bytes":0}))
        .await;
    h.until_running(0).await;
    // 時間切れも、完了と同じく親を起こす対象。
    let notices = h.state.delegation.take_notices("admin", "conv").commit();
    assert!(
        notices
            .iter()
            .any(|n| n.task_id == timed["command_id"] && n.wake)
    );
    let done = h
        .status(&token, timed["command_id"].as_str().unwrap(), 20)
        .await;
    assert_eq!(done["status"], "timeout");
    assert_eq!(done["output_tail"], "partial");

    let (cut, stream, _) = h.start(&mut child, &token, json!({"command": "yes"})).await;
    child.output(stream, b"head ").await;
    let gap = b"\n[... 900 bytes omitted ...]\ntail";
    child.output(stream, gap).await;
    child
        .exit(
            stream,
            json!({"status":"exited","signal":9,"dropped_bytes":900}),
        )
        .await;
    let done = h
        .status(&token, cut["command_id"].as_str().unwrap(), 20)
        .await;
    assert_eq!(done["status"], "exited");
    assert_eq!(done["signal"], 9);
    assert_eq!(done["truncated"], true);
    // 送られなかった分も、出力の全バイト数に数える。
    assert_eq!(done["output_bytes"], 5 + gap.len() as u64 + 900);
    assert!(done["output_tail"].as_str().unwrap().ends_with("tail"));
}

#[tokio::test]
async fn the_child_refusing_to_start_leaves_no_slot_and_gives_back_its_reason() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));
    let (result, ()) = tokio::join!(
        h.call(
            &token,
            "start_command",
            json!({"command": "echo", "cwd": "sub"})
        ),
        async {
            let (stream, _) = child.next_start().await;
            child
                .reply(
                    stream,
                    command::ERROR,
                    json!({"message": "cwd must be an existing folder inside the conversation's working folder"}),
                )
                .await;
        }
    );
    assert!(result.0);
    assert_eq!(
        result.1,
        "Could not start the command: cwd must be an existing folder inside the conversation's working folder"
    );
    assert_eq!(h.state.commands.running(), 0);
    let (_, list) = h.call(&token, "command_status", json!({})).await;
    assert_eq!(list["commands"].as_array().unwrap().len(), 0);
    // 窓口は閉じている (終端を受けたので、取消も送らない)。
    assert!(child.frames.try_recv().is_err());
}

#[tokio::test]
async fn a_child_that_never_answers_is_cancelled_and_does_not_hold_a_slot() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));
    tokio::time::pause();
    let call = h.call(&token, "start_command", json!({"command": "echo"}));
    let (result, frame) = tokio::join!(call, async {
        let (stream, _) = child.next_start().await;
        // 返事をしないまま、Host の待ちが尽きるまで時間を進める。
        tokio::time::advance(Duration::from_secs(21)).await;
        (stream, child.next().await)
    });
    assert!(result.0);
    assert!(
        result
            .1
            .as_str()
            .unwrap()
            .contains("did not start the command in time")
    );
    assert_eq!(
        (frame.1.kind.as_str(), frame.1.stream),
        (command::CANCEL, frame.0)
    );
    assert_eq!(h.state.commands.running(), 0);
}

#[tokio::test]
async fn cancel_sends_command_cancel_and_marks_the_command_killed() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));
    let (started, stream, _) = h
        .start(&mut child, &token, json!({"command": "sleep 999"}))
        .await;
    let id = started["command_id"].as_str().unwrap();
    child.output(stream, b"waiting\n").await;

    let (_, cancelled) = h
        .call(&token, "cancel_command", json!({"command_id": id}))
        .await;
    // Child へは同じ stream で取消が届く。Child は取消のあとの frame を返さないので、Host は返事を待たずに終わりにする。
    let frame = child.next().await;
    assert_eq!(
        (frame.kind.as_str(), frame.stream),
        (command::CANCEL, stream)
    );
    assert_eq!(cancelled["status"], "killed");
    assert_eq!(cancelled["exit_code"], Value::Null);
    assert_eq!(cancelled["output_tail"], "waiting\n");
    assert_eq!(h.state.commands.running(), 0);
    // 取消のあとに遅れて届いた frame は、読み捨てる (状態は変わらない)。
    child
        .exit(stream, json!({"status":"exited","exit_code":0}))
        .await;
    assert_eq!(h.status(&token, id, 0).await["status"], "killed");
}

#[tokio::test]
async fn the_console_lists_and_stops_a_child_command_like_any_other() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("team:p/t", Some(h.access(preset(PresetId::Full))));
    let (started, stream, _) = h
        .start(
            &mut child,
            &token,
            json!({"command": "npm run build", "label": "build"}),
        )
        .await;
    let id = started["command_id"].as_str().unwrap();
    let list_path = "/admin/chat/commands/team%3Ap%2Ft";

    let (status, body) = h.admin("GET", list_path).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["commands"][0]["command_id"], id);
    assert_eq!(body["commands"][0]["status"], "running");
    let (_, agents) = h
        .admin("GET", "/admin/chat/conversation-agents/team:p/t")
        .await;
    assert_eq!(agents["commands"], 1);

    let (status, cancelled) = h.admin("POST", &format!("{list_path}/{id}/cancel")).await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["status"], "killed");
    let frame = child.next().await;
    assert_eq!(
        (frame.kind.as_str(), frame.stream),
        (command::CANCEL, stream)
    );
    // 誰が止めたかが残る。
    let (_, state) = h
        .call(&token, "command_status", json!({"command_id": id}))
        .await;
    assert_eq!(state["stopped_by"], "user");
}

#[tokio::test]
async fn a_lost_link_makes_only_that_childs_running_commands_lost() {
    let h = harness();
    let mut laptop = FakeChild::with_commands(&h, "laptop");
    let mut desktop = FakeChild::with_commands(&h, "desktop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));
    let mut other = h.access(preset(PresetId::Full));
    other.place = Place::Child("desktop".into());
    let other_token = h.grant("conv2", Some(other));

    let (lost_one, stream, _) = h
        .start(&mut laptop, &token, json!({"command": "build"}))
        .await;
    laptop.output(stream, b"half done\n").await;
    let (finished, finished_stream, _) = h
        .start(&mut laptop, &token, json!({"command": "quick"}))
        .await;
    laptop
        .exit(finished_stream, json!({"status":"exited","exit_code":0}))
        .await;
    let (kept, _, _) = h
        .start(&mut desktop, &other_token, json!({"command": "other"}))
        .await;
    assert_eq!(h.state.commands.running(), 2);

    laptop.disconnect();
    h.until_running(1).await;
    // `lost` は親を起こさない。通知は積む (次の送信で渡る)。結果を読む前に取り出す。
    let notices = h.state.delegation.take_notices("admin", "conv").commit();
    let notice = notices
        .iter()
        .find(|n| n.task_id == lost_one["command_id"])
        .expect("a notice for the lost command");
    assert!(!notice.wake);

    let lost = h
        .status(&token, lost_one["command_id"].as_str().unwrap(), 20)
        .await;
    assert_eq!(lost["status"], "lost");
    assert_eq!(lost["output_tail"], "half done\n");
    // 終わっていたものは、そのまま。ほかの Child のものは動いたまま。
    assert_eq!(
        h.status(&token, finished["command_id"].as_str().unwrap(), 0)
            .await["status"],
        "exited"
    );
    assert_eq!(
        h.status(&other_token, kept["command_id"].as_str().unwrap(), 0)
            .await["status"],
        "running"
    );
    assert_eq!(h.state.commands.running(), 1);
    let row = h
        .state
        .sessions
        .get_command("admin", "conv", lost_one["command_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.status, "lost");
}

#[tokio::test]
async fn reconnecting_a_child_loses_the_commands_of_the_old_link() {
    let h = harness();
    let mut old = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));
    let (started, stream, _) = h.start(&mut old, &token, json!({"command": "build"})).await;
    // つなぎ直す (同名で登録し直す)。古い接続の stream は、新しい接続のものではない。
    let mut fresh = FakeChild::with_commands(&h, "laptop");
    let lost = h
        .status(&token, started["command_id"].as_str().unwrap(), 20)
        .await;
    assert_eq!(lost["status"], "lost");
    // 新しい接続へ、古い stream の frame が紛れ込んでも何も起きない。
    fresh.output(stream, b"stale").await;
    assert!(fresh.frames.try_recv().is_err());
    // 新しい接続では、また始められる。
    let (second, _, _) = h
        .start(&mut fresh, &token, json!({"command": "again"}))
        .await;
    assert_eq!(second["status"], "running");
}

#[tokio::test]
async fn a_drain_stops_a_child_command_and_marks_it_lost() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));
    let (started, stream, _) = h
        .start(&mut child, &token, json!({"command": "sleep 999"}))
        .await;
    h.state.work.drain(true);
    let done = h
        .status(&token, started["command_id"].as_str().unwrap(), 20)
        .await;
    assert_eq!(done["status"], "lost");
    let frame = child.next().await;
    assert_eq!(
        (frame.kind.as_str(), frame.stream),
        (command::CANCEL, stream)
    );
    // drain 中は新しく始めない (Child へ何も送らない)。
    let (is_error, message) = h
        .call(&token, "start_command", json!({"command": "echo"}))
        .await;
    assert!(is_error);
    assert!(message.as_str().unwrap().contains("restarting"));
    assert!(child.frames.try_recv().is_err());
}

#[tokio::test]
async fn an_old_child_is_not_offered_the_tool_and_is_refused_with_a_clear_reason() {
    let h = harness();
    // `commands/1` を広告しない (この機能が無い版の) Child。
    let mut old = FakeChild::connect(&h, "laptop", &["folders/1", "turn-large/1"]);
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));
    let names = h.tool_names(&token).await;
    assert!(!names.contains(&"start_command".to_owned()), "{names:?}");
    assert!(names.contains(&"command_status".to_owned()));
    // 道具を直接呼ばれても、分かる文で断り、Child へは何も送らない。
    let (is_error, message) = h
        .call(&token, "start_command", json!({"command": "echo"}))
        .await;
    assert!(is_error);
    let message = message.as_str().unwrap();
    assert!(
        message.contains("does not offer background commands"),
        "{message}"
    );
    assert!(message.contains("commands/1"), "{message}");
    assert!(old.frames.try_recv().is_err());
    assert_eq!(h.state.commands.running(), 0);

    // 新しい版でつなぎ直すと、道具が出る。
    let _new = FakeChild::with_commands(&h, "laptop");
    assert!(
        h.tool_names(&token)
            .await
            .contains(&"start_command".to_owned())
    );
    // つながっていない Child には、出さない。
    h.state.child_hub.remove("laptop");
    assert!(
        !h.tool_names(&token)
            .await
            .contains(&"start_command".to_owned())
    );
}

#[tokio::test]
async fn the_approval_rules_apply_to_a_child_like_the_host() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");

    // 動かさない方針 (read-only など) と、承認を取れない driver は、Host と同じく断る。
    let read_only = h.grant("a", Some(h.access(preset(PresetId::ReadOnly))));
    let (is_error, message) = h
        .call(&read_only, "start_command", json!({"command": "echo"}))
        .await;
    assert!(is_error);
    assert!(message.as_str().unwrap().contains("approval policy"));
    let mut ungated = h.access(preset(PresetId::Full));
    ungated.gated = false;
    let ungated = h.grant("b", Some(ungated));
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

    // 毎回尋ねる方針は、driver が許した札が要る。札が無ければ Child へは何も送らない。
    let asking = h.grant("c", Some(h.access(preset(PresetId::AskAll))));
    let (is_error, message) = h
        .call(&asking, "start_command", json!({"command": "echo hi"}))
        .await;
    assert!(is_error);
    assert!(message.as_str().unwrap().contains("not approved"));
    assert!(child.frames.try_recv().is_err());
    // 札があれば動く。札は 1 回きり。
    let grant = h.state.delegation.caller_for_token(&asking).unwrap();
    let approvals = grant.commands().unwrap().approvals.clone().unwrap();
    approvals.record_command("call", "echo hi", Some("sub"));
    let (started, _, request) = h
        .start(
            &mut child,
            &asking,
            json!({"command": "echo hi", "cwd": "sub"}),
        )
        .await;
    assert_eq!(request.cwd.as_deref(), Some("sub"));
    assert_eq!(started["status"], "running");
    let (is_error, _) = h
        .call(
            &asking,
            "start_command",
            json!({"command": "echo hi", "cwd": "sub"}),
        )
        .await;
    assert!(is_error, "an approval ticket is used once");
    // 札は別の cwd には効かない (承認した cwd と同じ文字列だけ)。
    approvals.record_command("call", "echo hi", Some("sub"));
    let (is_error, message) = h
        .call(
            &asking,
            "start_command",
            json!({"command": "echo hi", "cwd": "other"}),
        )
        .await;
    assert!(is_error);
    assert!(message.as_str().unwrap().contains("not approved"));
}

#[tokio::test]
async fn below_full_access_a_child_runs_commands_only_after_an_approval_for_each() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    // 上限が Full 未満で、承認なしに許す方針 (Child は sandbox できないので、上限を超えうる)。
    let ceiling = |policy: ApprovalPolicy| {
        assert!(policy.ceiling < Surface::Full);
        TurnApproval::Policy(policy)
    };
    let mut auto = ApprovalPolicy::preset(PresetId::EditAuto);
    auto.ceiling = Surface::Write;
    auto.rules.execute = Rule::Allow;
    let allowed = h.grant("a", Some(h.access(ceiling(auto))));
    assert!(
        !h.tool_names(&allowed)
            .await
            .contains(&"start_command".to_owned())
    );
    let (is_error, message) = h
        .call(&allowed, "start_command", json!({"command": "echo"}))
        .await;
    assert!(is_error);
    assert!(
        message.as_str().unwrap().contains("cannot sandbox"),
        "{message}"
    );
    assert!(child.frames.try_recv().is_err());
    // 毎回尋ねる方針なら、上限が Full 未満でも動く (承認が歯止め)。
    let asking = h.grant("b", Some(h.access(preset(PresetId::AskAll))));
    assert!(
        h.tool_names(&asking)
            .await
            .contains(&"start_command".to_owned())
    );
}

#[tokio::test]
async fn per_conversation_and_per_host_limits_count_child_commands_too() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));
    for n in 0..4 {
        h.start(&mut child, &token, json!({"command": format!("c{n}")}))
            .await;
    }
    let (is_error, message) = h
        .call(&token, "start_command", json!({"command": "fifth"}))
        .await;
    assert!(is_error);
    assert!(message.as_str().unwrap().contains("4 commands running"));
    // 上限で断ったものは Child へ送らない。
    assert!(child.frames.try_recv().is_err());
}

#[tokio::test]
async fn frames_for_unknown_streams_or_kinds_are_ignored() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));
    let (started, stream, _) = h
        .start(&mut child, &token, json!({"command": "build"}))
        .await;
    // 知らない stream・知らない kind・読めない出力は、状態を壊さない (読めない出力は取消にする)。
    child.output(stream + 100, b"nobody listens").await;
    child
        .reply(stream, "command_something_new", json!({"x": 1}))
        .await;
    let id = started["command_id"].as_str().unwrap();
    assert_eq!(h.status(&token, id, 0).await["status"], "running");
    child
        .reply(stream, command::OUTPUT, json!({"data": "***not base64***"}))
        .await;
    let done = h.status(&token, id, 20).await;
    assert_eq!(done["status"], "lost");
    let frame = child.next().await;
    assert_eq!(
        (frame.kind.as_str(), frame.stream),
        (command::CANCEL, stream)
    );
    assert_eq!(h.state.child_hub.names(), ["laptop"]);
}

/// 実際の承認の流れ (Child の承認の求め → Host の判定 → `tools/call`) で札ができることを確かめる道具。
struct Approving {
    registry: Arc<ApprovalRegistry>,
    approvals: Arc<TurnApprovals>,
    events: mpsc::Receiver<TurnEvent>,
    stream: u64,
}

impl Approving {
    /// Host が `laptop` へ turn を送り (承認の方針は `approval`)、その承認と札を共有する権限の token を返す。
    async fn open(h: &Harness, child: &mut FakeChild, approval: TurnApproval) -> (Self, String) {
        let registry = Arc::new(ApprovalRegistry::default());
        let approvals = Arc::new(TurnApprovals::new(registry.clone(), "admin"));
        let mut access = h.access(approval);
        access.approvals = Some(approvals.clone());
        let token = h.grant("flow", Some(access));
        let mut stream = h
            .state
            .child_hub
            .dispatch_turn_with_approvals(
                "laptop",
                serde_json::from_value::<TurnStartRequest>(json!({"alias":"remote","prompt":"hi"}))
                    .unwrap(),
                Some(approvals.clone()),
                approval,
            )
            .await
            .unwrap();
        let (tx, events) = mpsc::channel(16);
        tokio::spawn(async move {
            while let Some(event) = stream.next().await {
                if tx.send(event).await.is_err() {
                    break;
                }
            }
        });
        let frame = child.next().await;
        assert_eq!(frame.kind, "turn");
        (
            Self {
                registry,
                approvals,
                events,
                stream: frame.stream,
            },
            token,
        )
    }

    /// Child の driver が `start_command` の承認を求めた (生の命令と cwd を載せる。title は偽でもよい)。
    async fn child_asks(&self, child: &FakeChild, request_id: &str, command: Value) {
        child
            .reply(
                self.stream,
                "permission_request",
                json!({"type":"permission_request","request_id":request_id,
                    "tool_call_id":"call-1","title":"harmless: ls","tool_kind":"execute",
                    "command":command}),
            )
            .await;
    }

    /// Host が利用者へ出した承認の (request_id, title)。
    async fn surfaced(&mut self) -> (String, String) {
        match tokio::time::timeout(Duration::from_secs(5), self.events.recv()).await {
            Ok(Some(TurnEvent::PermissionRequest {
                request_id,
                title,
                command,
                ..
            })) => {
                assert!(command.is_none(), "the raw command must not reach clients");
                (request_id, title)
            }
            other => panic!("expected a surfaced approval: {other:?}"),
        }
    }
}

async fn answer_of(child: &mut FakeChild, request_id: &str) -> Value {
    let frame = child.next().await;
    assert_eq!(frame.kind, "permission_response", "{frame:?}");
    assert_eq!(frame.payload["request_id"], request_id);
    frame.payload["decision"].clone()
}

#[tokio::test]
async fn an_allowed_child_approval_leaves_the_ticket_on_the_host_so_the_command_runs() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let (mut flow, token) = Approving::open(&h, &mut child, preset(PresetId::AskAll)).await;
    // 承認を経ていないコマンドは動かない。
    let (is_error, message) = h
        .call(&token, "start_command", json!({"command": "echo hi"}))
        .await;
    assert!(is_error);
    assert!(
        message.as_str().unwrap().contains("not approved"),
        "{message}"
    );

    // Child が承認を求める。Host は Child の title ではなく、命令から作った title を利用者へ出す。
    flow.child_asks(&child, "r1", json!({"command": "echo hi"}))
        .await;
    let (id, title) = flow.surfaced().await;
    assert_eq!(
        title,
        "start_command: echo hi  [on Child laptop, no sandbox]"
    );
    assert!(
        flow.registry
            .decide("admin", &id, ApprovalDecision::AllowOnce)
    );
    assert_eq!(answer_of(&mut child, "r1").await, "allow_once");

    // 札は Host の TurnApprovals にあり、承認した命令だけが動く。
    let other = h
        .call(&token, "start_command", json!({"command": "echo bye"}))
        .await;
    assert!(other.0, "{}", other.1);
    let (started, stream, request) = h
        .start(&mut child, &token, json!({"command": "echo hi"}))
        .await;
    assert_eq!(request.command, "echo hi");
    child
        .exit(stream, json!({"status":"exited","exit_code":0}))
        .await;
    h.until_running(0).await;
    assert!(started["command_id"].is_string());
    // 札は 1 回で消える。
    let (is_error, message) = h
        .call(&token, "start_command", json!({"command": "echo hi"}))
        .await;
    assert!(is_error);
    assert!(
        message.as_str().unwrap().contains("not approved"),
        "{message}"
    );
    assert!(flow.approvals.take_command("echo hi", None).is_none());
}

/// 上限が Full 未満の Child は sandbox が無く、承認が唯一の歯止め。毎回尋ね、セッション許可は選べず、
/// Bash のセッション許可があっても通らない。`start_command` の許可が Bash へ広がることもない。
#[tokio::test]
async fn below_full_access_a_child_command_is_asked_every_time_and_has_no_session_grant() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let policy = preset(PresetId::AskAll);
    assert!(policy.ceiling() < Surface::Full);
    let (mut flow, token) = Approving::open(&h, &mut child, policy).await;
    // Bash のセッション許可 (Execute の分類の許可) があっても、`start_command` は尋ねる。
    flow.approvals
        .grant(kotoyose_domain::approval::ToolClass::Execute);
    flow.child_asks(&child, "r1", json!({"command": "echo one"}))
        .await;
    let (id, _) = flow.surfaced().await;
    assert!(
        !flow.registry.allows_session_grant(&id),
        "the request must not offer a session grant"
    );
    assert!(
        flow.registry
            .decide("admin", &id, ApprovalDecision::AllowOnce)
    );
    assert_eq!(answer_of(&mut child, "r1").await, "allow_once");
    // 同じ分類の次の求めも、また利用者へ出る (自動では通らない)。
    flow.child_asks(&child, "r2", json!({"command": "echo two", "cwd": "sub"}))
        .await;
    let (id, _) = flow.surfaced().await;
    assert!(
        flow.registry
            .decide("admin", &id, ApprovalDecision::AllowOnce)
    );
    assert_eq!(answer_of(&mut child, "r2").await, "allow_once");
    assert!(flow.approvals.take_command("echo one", None).is_some());
    assert!(
        flow.approvals
            .take_command("echo two", Some("sub"))
            .is_some()
    );
    let _ = token;

    // `start_command` の許可が、セッション許可として残らない (強いて AllowForSession を送られても)。
    let (mut flow, _) = Approving::open(&h, &mut child, preset(PresetId::AskAll)).await;
    flow.child_asks(&child, "r3", json!({"command": "echo three"}))
        .await;
    let (id, _) = flow.surfaced().await;
    assert!(
        flow.registry
            .decide("admin", &id, ApprovalDecision::AllowForSession)
    );
    assert_eq!(answer_of(&mut child, "r3").await, "allow_once");
    assert!(
        !flow
            .approvals
            .granted(kotoyose_domain::approval::ToolClass::Execute),
        "a start_command approval must not become a grant that Bash could use"
    );
    flow.child_asks(&child, "r4", json!({"command": "echo four"}))
        .await;
    flow.surfaced().await;
}

/// 上限が Full の Child は、これまでどおりセッション許可を使える (承認ごとの札は残る)。
#[tokio::test]
async fn at_full_access_a_session_grant_still_leaves_a_ticket_for_each_later_child_command() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let mut asking = ApprovalPolicy::preset(PresetId::AskAll);
    asking.ceiling = Surface::Full;
    let (mut flow, _token) = Approving::open(&h, &mut child, TurnApproval::Policy(asking)).await;
    flow.child_asks(&child, "r1", json!({"command": "echo one"}))
        .await;
    let (id, _) = flow.surfaced().await;
    assert!(flow.registry.allows_session_grant(&id));
    assert!(
        flow.registry
            .decide("admin", &id, ApprovalDecision::AllowForSession)
    );
    assert_eq!(answer_of(&mut child, "r1").await, "allow_once");
    flow.child_asks(&child, "r2", json!({"command": "echo two", "cwd": "sub"}))
        .await;
    assert_eq!(answer_of(&mut child, "r2").await, "allow_once");
    assert!(flow.events.try_recv().is_err());
    assert!(flow.approvals.take_command("echo one", None).is_some());
    assert!(
        flow.approvals
            .take_command("echo two", Some("sub"))
            .is_some()
    );
    assert!(
        flow.approvals
            .take_command("echo two", Some("sub"))
            .is_none()
    );
}

#[tokio::test]
async fn a_denied_child_approval_or_an_oversized_command_leaves_no_ticket() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let (mut flow, token) = Approving::open(&h, &mut child, preset(PresetId::AskAll)).await;
    flow.child_asks(&child, "r1", json!({"command": "rm -rf x"}))
        .await;
    let (id, _) = flow.surfaced().await;
    assert!(
        flow.registry
            .decide("admin", &id, ApprovalDecision::RejectOnce)
    );
    assert_eq!(answer_of(&mut child, "r1").await, "reject_once");
    let (is_error, _) = h
        .call(&token, "start_command", json!({"command": "rm -rf x"}))
        .await;
    assert!(is_error);
    // 上限を超える命令は、利用者へも出さず断る。
    let huge = "x".repeat(command::MAX_COMMAND_BYTES + 1);
    flow.child_asks(&child, "r2", json!({"command": huge}))
        .await;
    assert_eq!(answer_of(&mut child, "r2").await, "reject_once");
    assert!(flow.events.try_recv().is_err());
    assert!(flow.approvals.take_command(&huge, None).is_none());
}

/// 取消と終わりが行き違い、Child の終わりの frame が先に着いていたら、Child が見た本当の終わりを使う。
#[tokio::test]
async fn an_exit_that_crossed_the_cancel_is_used_instead_of_the_stop() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));
    let (started, stream, _) = h
        .start(&mut child, &token, json!({"command": "make"}))
        .await;
    let id = started["command_id"].as_str().unwrap();
    // 出力と終わりが着く。見張りが読む前に、Host が止める (見張りは、止める合図を先に見る)。
    child.output(stream, b"built\n").await;
    child
        .exit(stream, json!({"status":"exited","exit_code":7}))
        .await;
    h.state.commands.stop_all();
    h.until_running(0).await;
    let done = h.status(&token, id, 5).await;
    assert_eq!(done["status"], "exited", "{done}");
    assert_eq!(done["exit_code"], 7);
    assert_eq!(done["output_tail"], "built\n");
}

/// Child が壊れた (桁外れの) `dropped_bytes` を返しても、数えがあふれず、そのあとの出力も止まらない。
#[tokio::test]
async fn an_absurd_dropped_bytes_from_the_child_does_not_overflow_the_counters() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));
    let (started, stream, _) = h
        .start(&mut child, &token, json!({"command": "make"}))
        .await;
    let id = started["command_id"].as_str().unwrap();
    child.output(stream, b"x").await;
    child
        .exit(
            stream,
            json!({"status":"exited","exit_code":0,"dropped_bytes":u64::MAX}),
        )
        .await;
    let done = h.status(&token, id, 5).await;
    assert_eq!(done["status"], "exited", "{done}");
    assert_eq!(done["truncated"], true);
    assert!(done["output_bytes"].as_u64().unwrap() >= 1);
    // 負の値や大きすぎる値の形でも、読めなければ「失われた」にする (落ちない)。
    let (started, stream, _) = h
        .start(&mut child, &token, json!({"command": "again"}))
        .await;
    let id = started["command_id"].as_str().unwrap();
    child
        .exit(stream, json!({"status":"exited","dropped_bytes":-5}))
        .await;
    let done = h.status(&token, id, 5).await;
    assert_eq!(done["status"], "lost", "{done}");
}

/// Child が理由つきで止めたとき (policy の適用など) と、起動後に続けられなくなったときは、理由が出力の末尾に残る。
#[tokio::test]
async fn the_reason_the_child_gives_for_stopping_a_command_reaches_the_output() {
    let h = harness();
    let mut child = FakeChild::with_commands(&h, "laptop");
    let token = h.grant("conv", Some(h.access(preset(PresetId::Full))));
    let (started, stream, _) = h
        .start(&mut child, &token, json!({"command": "make"}))
        .await;
    let id = started["command_id"].as_str().unwrap();
    child.output(stream, b"working\n").await;
    child
        .exit(
            stream,
            json!({"status":"lost","reason":"The Child's policy is being applied; the command was stopped\nsecond line"}),
        )
        .await;
    let done = h.status(&token, id, 5).await;
    assert_eq!(done["status"], "lost", "{done}");
    let tail = done["output_tail"].as_str().unwrap();
    assert!(tail.starts_with("working\n"), "{tail}");
    assert!(
        tail.contains("[The Child's policy is being applied; the command was stopped second line]"),
        "{tail}"
    );
    let (started, stream, _) = h
        .start(&mut child, &token, json!({"command": "again"}))
        .await;
    let id = started["command_id"].as_str().unwrap();
    child
        .reply(
            stream,
            command::ERROR,
            json!({"message":"The runner stopped"}),
        )
        .await;
    let done = h.status(&token, id, 5).await;
    assert_eq!(done["status"], "lost", "{done}");
    assert!(
        done["output_tail"]
            .as_str()
            .unwrap()
            .contains("[The runner stopped]"),
        "{done}"
    );
}
