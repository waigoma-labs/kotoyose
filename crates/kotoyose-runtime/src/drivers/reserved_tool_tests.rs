//! 予約 MCP `kotoyose` のツールは preset / 旧 mode を問わず確認なしで許可する (C4)。
use super::*;
use kotoyose_domain::approval::{ApprovalPolicy, PresetId};
use std::sync::Arc;

/// サーバーが予約 MCP を足した turn。
pub(super) fn request(
    approval: TurnApproval,
    approvals: Option<Arc<TurnApprovals>>,
) -> TurnRequest {
    let mut req = bare(approval, approvals);
    req.mcps.insert(
        "kotoyose".into(),
        kotoyose_domain::McpServer::Http {
            url: "http://127.0.0.1:1/v1/mcp".into(),
            headers: Default::default(),
        },
    );
    req
}

/// 予約 MCP の無い turn。
pub(super) fn bare(approval: TurnApproval, approvals: Option<Arc<TurnApprovals>>) -> TurnRequest {
    TurnRequest {
        conversation_key: String::new(),
        alias_name: String::new(),
        model: String::new(),
        messages: Vec::new(),
        cwd: None,
        reasoning_effort: None,
        approval,
        timeout_seconds: 30,
        fork_from: None,
        turn_reference: Default::default(),
        resume_session_id: None,
        system_prompt: None,
        mcps: Default::default(),
        resolved_secret: None,
        approvals,
        isolated: false,
        read_only_mounts: Vec::new(),
        file_dirs: Default::default(),
        rate_limits: None,
        claude_tools: None,
        claude_disallowed_tools: Vec::new(),
        disable_background_tasks: false,
        claude_config_dir: None,
        session_restarted: Default::default(),
        oneshot: None,
        only_tools: None,
        steer: None,
    }
}

fn policy(id: PresetId) -> TurnApproval {
    TurnApproval::Policy(ApprovalPolicy::preset(id))
}

fn approvals() -> Arc<TurnApprovals> {
    Arc::new(TurnApprovals::new(
        Arc::new(crate::ApprovalRegistry::default()),
        "owner",
    ))
}

fn approvals_modes() -> Vec<(&'static str, TurnApproval)> {
    vec![
        ("read-only", policy(PresetId::ReadOnly)),
        ("edit-auto", policy(PresetId::EditAuto)),
        ("edit-auto-ask", policy(PresetId::EditAutoAsk)),
        ("ask-all", policy(PresetId::AskAll)),
        (
            "legacy-read-client",
            TurnApproval::Legacy {
                surface: Surface::Read,
                approval: ApprovalMode::Client,
            },
        ),
        (
            "legacy-read-auto",
            TurnApproval::Legacy {
                surface: Surface::Read,
                approval: ApprovalMode::Auto,
            },
        ),
    ]
}

/// 会話の名前・作業フォルダ・やることメモの道具は、どの driver でも承認なしで通る (予約 MCP のものに限る)。
#[tokio::test]
async fn conversation_tools_are_approval_free_in_every_driver() {
    use kotoyose_domain::delegation::CONVERSATION_TOOLS;
    let req = request(policy(PresetId::ReadOnly), None);
    let bare = bare(policy(PresetId::ReadOnly), None);
    for tool in CONVERSATION_TOOLS {
        assert!(
            is_reserved_delegation_tool(&req, "kotoyose", tool),
            "{tool}"
        );
        assert!(!is_reserved_delegation_tool(&req, "other", tool), "{tool}");
        assert!(
            !is_reserved_delegation_tool(&bare, "kotoyose", tool),
            "{tool}"
        );
        let (tx, mut rx) = mpsc::channel(4);
        let name = format!("mcp__kotoyose__{tool}");
        assert!(
            claude::claude_permission(&req, &tx, "id", &name, &Value::Null)
                .await
                .unwrap(),
            "{tool}"
        );
        let call = serde_json::json!({"toolCallId": "t",
            "title": format!("{tool} (kotoyose MCP Server)"), "kind": "other"});
        assert!(
            acp::acp_permission(&req, &tx, &call).await.unwrap(),
            "{tool}"
        );
        assert!(rx.try_recv().is_err(), "{tool}: no permission request");
    }
    let mut req = req;
    req.mcps.insert(
        "kotoyose".into(),
        kotoyose_domain::McpServer::Http {
            url: "http://127.0.0.1:1/mcp".into(),
            headers: Default::default(),
        },
    );
    let servers = codex::codex_mcp_servers(&req).unwrap();
    let disabled = servers["kotoyose"]["disabled_tools"].as_array().unwrap();
    for tool in CONVERSATION_TOOLS {
        assert!(!disabled.iter().any(|name| name == tool), "{tool}");
    }
}

#[test]
fn predicate_accepts_only_the_reserved_server_and_its_tools() {
    let req = request(policy(PresetId::ReadOnly), None);
    for tool in kotoyose_domain::delegation::DELEGATION_TOOLS {
        assert!(
            is_reserved_delegation_tool(&req, "kotoyose", tool),
            "{tool}"
        );
    }
    assert!(!is_reserved_delegation_tool(
        &req,
        "kotoyose2",
        "list_agents"
    ));
    assert!(!is_reserved_delegation_tool(&req, "other", "list_agents"));
    assert!(!is_reserved_delegation_tool(&req, "kotoyose", ""));
    // 公開していない名前や、区切りを含む名前は対象外。
    for tool in [
        "x__list_agents",
        "list_agents ",
        "List_Agents",
        "wipe the disk",
        "evil",
    ] {
        assert!(
            !is_reserved_delegation_tool(&req, "kotoyose", tool),
            "{tool}"
        );
    }
    // サーバーが予約 MCP を足していない turn では、名前が合っても許可しない。
    let bare = bare(policy(PresetId::ReadOnly), None);
    assert!(!is_reserved_delegation_tool(
        &bare,
        "kotoyose",
        "list_agents"
    ));
}

#[tokio::test]
async fn forged_names_keep_the_preset() {
    let (tx, _rx) = mpsc::channel(4);
    let req = request(policy(PresetId::ReadOnly), None);
    // `kotoyose__x` という名前の MCP の道具は、予約 MCP の道具に見えても許可しない。
    for name in [
        "mcp__kotoyose__x__list_agents",
        "mcp__kotoyose__evil",
        "mcp__kotoyose_list_agents",
    ] {
        assert!(
            !claude::claude_permission(&req, &tx, "id", name, &Value::Null)
                .await
                .unwrap(),
            "{name}"
        );
    }
    // ACP: 実行の分類を持つ道具や、公開していない名前は、title が合っても許可しない。
    for (title, kind) in [
        ("list_agents (kotoyose MCP Server)", "execute"),
        ("list_agents (kotoyose MCP Server)", "edit"),
        ("wipe the disk (kotoyose MCP Server)", "other"),
    ] {
        let tool = serde_json::json!({"toolCallId": "t", "title": title, "kind": kind});
        assert!(
            !acp::acp_permission(&req, &tx, &tool).await.unwrap(),
            "{title} / {kind}"
        );
    }
    // 予約 MCP を足していない turn では、正しい名前でも preset に従う。
    let bare = bare(policy(PresetId::ReadOnly), None);
    assert!(
        !claude::claude_permission(&bare, &tx, "id", "mcp__kotoyose__list_agents", &Value::Null)
            .await
            .unwrap()
    );
}

#[test]
fn name_parsers_split_server_and_tool() {
    assert_eq!(
        claude_mcp_tool("mcp__kotoyose__list_agents"),
        Some(("kotoyose", "list_agents"))
    );
    assert_eq!(claude_mcp_tool("Bash"), None);
    assert_eq!(
        acp_mcp_tool("list_agents (kotoyose MCP Server)"),
        Some(("kotoyose", "list_agents"))
    );
    assert_eq!(acp_mcp_tool("kotoyose: list_agents"), None);
}

#[tokio::test]
async fn claude_allows_reserved_tools_without_asking() {
    for (label, mode) in approvals_modes() {
        let (tx, mut rx) = mpsc::channel(4);
        let req = request(mode, Some(approvals()));
        assert!(
            claude::claude_permission(&req, &tx, "id", "mcp__kotoyose__list_agents", &Value::Null)
                .await
                .unwrap(),
            "{label}"
        );
        assert!(rx.try_recv().is_err(), "{label}: no permission request");
    }
}

#[tokio::test]
async fn claude_keeps_other_mcp_behaviour() {
    let (tx, mut rx) = mpsc::channel(4);
    let req = request(policy(PresetId::ReadOnly), None);
    assert!(
        !claude::claude_permission(&req, &tx, "id", "mcp__other__list_agents", &Value::Null)
            .await
            .unwrap()
    );
    let req = request(policy(PresetId::AskAll), Some(approvals()));
    let ask = tokio::spawn(async move {
        claude::claude_permission(&req, &tx, "id", "mcp__other__list_agents", &Value::Null).await
    });
    assert!(matches!(
        rx.recv().await,
        Some(TurnEvent::PermissionRequest { .. })
    ));
    ask.abort();
}

#[tokio::test]
async fn acp_allows_reserved_tools_without_asking() {
    let tool = serde_json::json!({"toolCallId":"t","title":"list_agents (kotoyose MCP Server)","kind":"other"});
    for (label, mode) in approvals_modes() {
        let (tx, mut rx) = mpsc::channel(4);
        let req = request(mode, Some(approvals()));
        assert!(
            acp::acp_permission(&req, &tx, &tool).await.unwrap(),
            "{label}"
        );
        assert!(rx.try_recv().is_err(), "{label}: no permission request");
    }
}

#[tokio::test]
async fn acp_keeps_other_mcp_behaviour() {
    let tool = serde_json::json!({"toolCallId":"t","title":"list_agents (other MCP Server)","kind":"other"});
    let (tx, _rx) = mpsc::channel(4);
    let req = request(policy(PresetId::ReadOnly), None);
    assert!(!acp::acp_permission(&req, &tx, &tool).await.unwrap());
}

#[test]
fn codex_approves_only_the_reserved_server_config() {
    use kotoyose_domain::McpServer;
    let mut req = request(policy(PresetId::ReadOnly), None);
    for name in ["kotoyose", "other"] {
        req.mcps.insert(
            name.into(),
            McpServer::Http {
                url: "http://127.0.0.1:1/mcp".into(),
                headers: Default::default(),
            },
        );
    }
    let servers = codex::codex_mcp_servers(&req).unwrap();
    // 予約 MCP はサーバー全体を approve にし、コマンドの道具だけを Codex には出さない。
    assert_eq!(
        servers["kotoyose"]["default_tools_approval_mode"],
        "approve"
    );
    assert_eq!(
        servers["kotoyose"]["disabled_tools"],
        serde_json::json!(kotoyose_domain::delegation::BACKGROUND_TOOLS)
    );
    // 承認を省く 7 つ (委譲の 5 つと承認への答えの 2 つ) は、Codex でも出す: `disabled_tools` に入れない。
    let disabled = servers["kotoyose"]["disabled_tools"].as_array().unwrap();
    for tool in kotoyose_domain::delegation::DELEGATION_TOOLS {
        assert!(!disabled.iter().any(|name| name == tool), "{tool}");
    }
    assert!(servers["kotoyose"].get("tools").is_none());
    assert!(
        servers["other"]
            .get("default_tools_approval_mode")
            .is_none()
    );
    assert!(servers["other"].get("tools").is_none());
    assert!(servers["other"].get("disabled_tools").is_none());
}

#[test]
fn background_tools_never_join_the_approval_free_list() {
    let req = request(policy(PresetId::Full), None);
    for tool in kotoyose_domain::delegation::BACKGROUND_TOOLS {
        assert!(
            !is_reserved_delegation_tool(&req, "kotoyose", tool),
            "{tool}"
        );
        assert!(reserved_background_kind(&req, "kotoyose", tool).is_some());
        // 予約 MCP でなければ読み替えない。
        assert_eq!(reserved_background_kind(&req, "other", tool), None);
        let bare = bare(policy(PresetId::Full), None);
        assert_eq!(reserved_background_kind(&bare, "kotoyose", tool), None);
    }
    assert_eq!(
        reserved_background_kind(&req, "kotoyose", "list_agents"),
        None
    );
}

/// 承認を待つ要求が出たら、その title と種類を返す。出なければ None。
async fn asked(mode: TurnApproval, name: &str, input: Value) -> (bool, Option<(String, String)>) {
    let (tx, mut rx) = mpsc::channel(4);
    let approvals = approvals();
    let req = request(mode, Some(approvals));
    let name = name.to_owned();
    let run =
        tokio::spawn(
            async move { claude::claude_permission(&req, &tx, "id", &name, &input).await },
        );
    let request = tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv()).await;
    match request {
        Ok(Some(TurnEvent::PermissionRequest {
            title, tool_kind, ..
        })) => {
            run.abort();
            (false, Some((title, tool_kind)))
        }
        _ => (run.await.unwrap().unwrap(), None),
    }
}

#[tokio::test]
async fn claude_start_command_follows_the_execute_rule_and_shows_the_command() {
    let input = serde_json::json!({"command": "cargo test\n--workspace", "cwd": "."});
    let name = "mcp__kotoyose__start_command";
    // read-only / edit-auto は断り、尋ねない。
    for id in [PresetId::ReadOnly, PresetId::EditAuto] {
        assert_eq!(
            asked(policy(id), name, input.clone()).await,
            (false, None),
            "{id:?}"
        );
    }
    // 毎回尋ねる preset。title にコマンドが出て、種類は execute (Bash と同じ)。
    for id in [PresetId::AskAll, PresetId::EditAutoAsk, PresetId::Auto] {
        let (allowed, request) = asked(policy(id), name, input.clone()).await;
        assert!(!allowed, "{id:?}");
        assert_eq!(
            request,
            Some((
                "start_command: cargo test⏎--workspace  (in .)".to_owned(),
                "execute".to_owned()
            )),
            "{id:?}"
        );
    }
    // full は尋ねず許す。
    assert_eq!(
        asked(policy(PresetId::Full), name, input.clone()).await,
        (true, None)
    );
    // 命令が見えない (無い・文字列でない) ときは、確認を経る方針では尋ねずに断る。確認なしの方針 (full) は従来どおり。
    assert_eq!(
        asked(policy(PresetId::AskAll), name, serde_json::json!({})).await,
        (false, None)
    );
    assert_eq!(
        asked(
            policy(PresetId::Full),
            name,
            serde_json::json!({"command": 5})
        )
        .await,
        (true, None)
    );
}

#[tokio::test]
async fn claude_command_status_and_cancel_pass_in_every_preset_without_asking() {
    for (label, mode) in approvals_modes() {
        // 旧 alias の個別承認 (Client) は、Read など他の道具と同じく尋ねる。
        if matches!(
            mode,
            TurnApproval::Legacy {
                approval: ApprovalMode::Client,
                ..
            }
        ) {
            continue;
        }
        for tool in [
            "mcp__kotoyose__command_status",
            "mcp__kotoyose__cancel_command",
        ] {
            assert_eq!(
                asked(mode, tool, Value::Null).await,
                (true, None),
                "{label} / {tool}"
            );
        }
    }
}

#[tokio::test]
async fn claude_start_command_shares_the_session_grant_with_bash() {
    let (tx, mut rx) = mpsc::channel(4);
    let approvals = approvals();
    approvals.grant(kotoyose_domain::approval::ToolClass::Execute);
    let req = request(policy(PresetId::AskAll), Some(approvals));
    let input = serde_json::json!({"command": "ls"});
    assert!(
        claude::claude_permission(&req, &tx, "id", "mcp__kotoyose__start_command", &input)
            .await
            .unwrap()
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn forged_background_names_do_not_skip_the_preset() {
    let (tx, _rx) = mpsc::channel(4);
    // 予約 MCP が無い turn の同名の道具は、種類を読み替えない (other)。read-only では断る。
    let bare = bare(policy(PresetId::ReadOnly), None);
    for name in [
        "mcp__kotoyose__command_status",
        "mcp__kotoyose__cancel_command",
    ] {
        assert!(
            !claude::claude_permission(&bare, &tx, "id", name, &Value::Null)
                .await
                .unwrap(),
            "{name}"
        );
    }
    // 予約 MCP でも、公開していない名前や区切りを含む名前は読み替えない。
    let req = request(policy(PresetId::ReadOnly), None);
    for name in [
        "mcp__kotoyose__command_status__x",
        "mcp__kotoyose__Command_Status",
        "mcp__kotoyose2__command_status",
    ] {
        assert!(
            !claude::claude_permission(&req, &tx, "id", name, &Value::Null)
                .await
                .unwrap(),
            "{name}"
        );
    }
}

#[tokio::test]
async fn acp_start_command_is_execute_even_when_the_agent_says_other() {
    let tool = |title: &str, kind: &str, command: Option<&str>| {
        let mut tool = serde_json::json!({"toolCallId": "t", "title": title, "kind": kind});
        if let Some(command) = command {
            tool["rawInput"] = serde_json::json!({"command": command});
        }
        tool
    };
    let start = "start_command (kotoyose MCP Server)";
    // read-only は断る。
    for kind in ["other", ""] {
        let (tx, mut rx) = mpsc::channel(4);
        let req = request(policy(PresetId::ReadOnly), None);
        assert!(
            !acp::acp_permission(&req, &tx, &tool(start, kind, Some("ls")))
                .await
                .unwrap()
        );
        assert!(rx.try_recv().is_err());
    }
    // ask-all は execute として尋ね、rawInput のコマンドを title に出す。
    let (tx, mut rx) = mpsc::channel(4);
    let req = request(policy(PresetId::AskAll), Some(approvals()));
    let run = tokio::spawn(async move {
        acp::acp_permission(&req, &tx, &tool(start, "other", Some("make test"))).await
    });
    match rx.recv().await {
        Some(TurnEvent::PermissionRequest {
            title, tool_kind, ..
        }) => {
            assert_eq!(title, "start_command: make test");
            assert_eq!(tool_kind, "execute");
        }
        other => panic!("{other:?}"),
    }
    run.abort();
    // status / cancel は read-only でも尋ねずに許す。
    for title in [
        "command_status (kotoyose MCP Server)",
        "cancel_command (kotoyose MCP Server)",
    ] {
        let (tx, mut rx) = mpsc::channel(4);
        let req = request(policy(PresetId::ReadOnly), None);
        assert!(
            acp::acp_permission(&req, &tx, &tool(title, "other", None))
                .await
                .unwrap(),
            "{title}"
        );
        assert!(rx.try_recv().is_err());
        // エージェントが execute と申告した偽の title は、読み替えず断る。
        assert!(
            !acp::acp_permission(&req, &tx, &tool(title, "execute", None))
                .await
                .unwrap(),
            "{title} / execute"
        );
    }
    // 予約でないサーバーの同名の道具は、他の MCP と同じ扱い。
    let (tx, _rx) = mpsc::channel(4);
    let req = request(policy(PresetId::ReadOnly), None);
    assert!(
        !acp::acp_permission(
            &req,
            &tx,
            &tool("command_status (other MCP Server)", "other", None)
        )
        .await
        .unwrap()
    );
}

#[test]
fn command_titles_are_single_line_and_capped_after_redaction() {
    assert_eq!(command_approval_title(None, None), "start_command");
    assert_eq!(command_approval_title(Some("  \n "), None), "start_command");
    // 改行は空白にせず `⏎` で見せる (CRLF は 1 つ)。ほかの制御文字は空白。
    assert_eq!(
        command_approval_title(Some("a\nb\tc\r\nd\re"), None),
        "start_command: a⏎b c⏎d⏎e"
    );
    // 書式文字 (Cf): 右から左への上書き・ゼロ幅・BOM も空白にする。行・段落の区切りは `⏎`。
    assert_eq!(
        command_approval_title(Some("ls\u{202E}gpj.txt\u{200B}x\u{FEFF}y\u{2028}z"), None),
        "start_command: ls gpj.txt x y⏎z"
    );
    // 表示の上限は文字数で数え、伏せた後に切る。
    let long = "あ".repeat(COMMAND_TITLE_MAX_CHARS + 50);
    let mut event = TurnEvent::PermissionRequest {
        request_id: "r".into(),
        tool_call_id: "t".into(),
        title: command_approval_title(Some(&long), None),
        tool_kind: "execute".into(),
        questions: None,
        command: None,
        review: Vec::new(),
        once: false,
    };
    cap_tool_event(&mut event);
    let TurnEvent::PermissionRequest { title, .. } = &event else {
        unreachable!()
    };
    // 先頭の 200 文字と、全体の長さ。
    let total = COMMAND_TITLE_MAX_CHARS + 50;
    assert_eq!(
        *title,
        format!(
            "{COMMAND_TITLE_PREFIX}{}… ({total} chars)",
            "あ".repeat(COMMAND_TITLE_MAX_CHARS)
        )
    );
    // 上限内や、他の道具の title は触らない。
    for original in [
        "start_command: ls",
        "Bash",
        &format!("x{}", "y".repeat(500)),
    ] {
        let mut event = TurnEvent::PermissionRequest {
            request_id: "r".into(),
            tool_call_id: "t".into(),
            title: original.into(),
            tool_kind: "execute".into(),
            questions: None,
            command: None,
            review: Vec::new(),
            once: false,
        };
        cap_tool_event(&mut event);
        let TurnEvent::PermissionRequest { title, .. } = &event else {
            unreachable!()
        };
        assert_eq!(title, original);
    }
}

/// 利用者の答えを返す。要求が出るのを待って、`decision` で答える。
async fn answer_next(
    registry: &Arc<crate::ApprovalRegistry>,
    rx: &mut mpsc::Receiver<TurnEvent>,
    decision: ApprovalDecision,
) -> String {
    let Some(TurnEvent::PermissionRequest {
        request_id, title, ..
    }) = rx.recv().await
    else {
        panic!("no permission request");
    };
    assert!(registry.decide("owner", &request_id, decision));
    title
}

fn approvals_with(registry: &Arc<crate::ApprovalRegistry>) -> Arc<TurnApprovals> {
    Arc::new(TurnApprovals::new(registry.clone(), "owner"))
}

#[tokio::test]
async fn an_approved_start_command_leaves_a_one_time_ticket_for_that_command_only() {
    let registry = Arc::new(crate::ApprovalRegistry::default());
    let approvals = approvals_with(&registry);
    let req = request(policy(PresetId::AskAll), Some(approvals.clone()));
    let (tx, mut rx) = mpsc::channel(4);
    let input = serde_json::json!({"command": "make test"});
    let allowed =
        claude::claude_permission(&req, &tx, "call-1", "mcp__kotoyose__start_command", &input);
    let (allowed, title) = tokio::join!(
        allowed,
        answer_next(&registry, &mut rx, ApprovalDecision::AllowOnce)
    );
    assert!(allowed.unwrap());
    assert_eq!(title, "start_command: make test");
    // 別のコマンドの札は無い。同じコマンドの札は 1 度だけ使える。
    assert_eq!(approvals.take_command("make deploy", None), None);
    assert_eq!(
        approvals.take_command("make test", None),
        Some("call-1".into())
    );
    assert_eq!(approvals.take_command("make test", None), None);
    // 断ったら札は残らない。
    let allowed =
        claude::claude_permission(&req, &tx, "call-2", "mcp__kotoyose__start_command", &input);
    let (allowed, _) = tokio::join!(
        allowed,
        answer_next(&registry, &mut rx, ApprovalDecision::RejectOnce)
    );
    assert!(!allowed.unwrap());
    assert_eq!(approvals.take_command("make test", None), None);
}

#[tokio::test]
async fn a_session_grant_still_leaves_a_ticket_and_full_needs_none() {
    let (tx, mut rx) = mpsc::channel(4);
    let approvals = approvals();
    approvals.grant(kotoyose_domain::approval::ToolClass::Execute);
    let req = request(policy(PresetId::AskAll), Some(approvals.clone()));
    let input = serde_json::json!({"command": "ls"});
    assert!(
        claude::claude_permission(&req, &tx, "c", "mcp__kotoyose__start_command", &input)
            .await
            .unwrap()
    );
    assert!(rx.try_recv().is_err());
    assert_eq!(approvals.take_command("ls", None), Some("c".into()));
    // Full は確認なしで許可する。サーバーも札を求めない (`execute_asks` が偽)。
    assert!(!policy(PresetId::Full).execute_asks());
}

/// sandbox の無い Host (Windows)。上限が Full 未満なら、セッション許可があっても毎回尋ね、答えも 1 回限りにする。
#[tokio::test]
async fn without_a_sandbox_every_command_below_full_is_asked_about_once() {
    let registry = Arc::new(crate::ApprovalRegistry::default());
    let approvals =
        Arc::new(TurnApprovals::new(registry.clone(), "owner").without_command_sandbox());
    approvals.grant(kotoyose_domain::approval::ToolClass::Execute);
    let req = request(policy(PresetId::EditAutoAsk), Some(approvals.clone()));
    let (tx, mut rx) = mpsc::channel(4);
    let long = "x".repeat(COMMAND_TITLE_MAX_CHARS * 3);
    for (id, command) in [("call-1", "make"), ("call-2", "make"), ("call-3", &long)] {
        let input = serde_json::json!({"command": command, "cwd": "sub"});
        let run = claude::claude_permission(&req, &tx, id, "mcp__kotoyose__start_command", &input);
        let answer = async {
            let mut event = rx.recv().await.expect("a permission request");
            cap_tool_event(&mut event);
            let TurnEvent::PermissionRequest {
                request_id,
                title,
                once,
                ..
            } = event
            else {
                panic!("no permission request");
            };
            assert!(title.ends_with("  (in sub)  [no sandbox]"), "{title}");
            // セッション許可は選べない。Console にも、そのボタンを出させない。
            assert!(once);
            assert!(!registry.allows_session_grant(&request_id));
            assert!(registry.decide("owner", &request_id, ApprovalDecision::AllowOnce));
        };
        let (allowed, ()) = tokio::join!(run, answer);
        assert!(allowed.unwrap());
        assert_eq!(
            approvals.take_command(command, Some("sub")),
            Some(id.into())
        );
    }
    // 断れば札も残らない。
    let input = serde_json::json!({"command": "make"});
    let run =
        claude::claude_permission(&req, &tx, "call-4", "mcp__kotoyose__start_command", &input);
    let (allowed, _) = tokio::join!(
        run,
        answer_next(&registry, &mut rx, ApprovalDecision::RejectOnce)
    );
    assert!(!allowed.unwrap());
    assert_eq!(approvals.take_command("make", None), None);
    // Full は尋ねない。Bash のセッション許可は、これまでどおり効く。
    let full = request(policy(PresetId::Full), Some(approvals.clone()));
    for (req, tool) in [(&full, "mcp__kotoyose__start_command"), (&req, "Bash")] {
        assert!(
            claude::claude_permission(req, &tx, "call-5", tool, &input)
                .await
                .unwrap(),
            "{tool}"
        );
    }
    assert!(rx.try_recv().is_err());
}

/// Child の turn。承認は Host が判断して札を残すので、Child は自動で許さず、命令と cwd を載せて求め、札は残さない。
#[tokio::test]
async fn a_child_turn_always_sends_the_raw_command_to_the_host_and_keeps_no_ticket() {
    let registry = Arc::new(crate::ApprovalRegistry::default());
    let approvals = Arc::new(TurnApprovals::new(registry.clone(), "owner").relaying_commands());
    // Child 側のセッション許可があっても通さない (許可の判断は Host のもの)。
    approvals.grant(kotoyose_domain::approval::ToolClass::Execute);
    let req = request(policy(PresetId::AskAll), Some(approvals.clone()));
    let (tx, mut rx) = mpsc::channel(4);
    let input = serde_json::json!({"command": "make\ntest", "cwd": "sub"});
    let run =
        claude::claude_permission(&req, &tx, "call-1", "mcp__kotoyose__start_command", &input);
    let answer = async {
        let Some(TurnEvent::PermissionRequest {
            request_id,
            title,
            tool_kind,
            command,
            ..
        }) = rx.recv().await
        else {
            panic!("no permission request");
        };
        assert_eq!(tool_kind, "execute");
        assert_eq!(title, "start_command: make⏎test  (in sub)");
        assert_eq!(
            command,
            Some(kotoyose_domain::ApprovalCommand {
                command: "make\ntest".into(),
                cwd: Some("sub".into()),
            })
        );
        assert!(registry.decide("owner", &request_id, ApprovalDecision::AllowOnce));
    };
    let (allowed, ()) = tokio::join!(run, answer);
    assert!(allowed.unwrap());
    assert_eq!(approvals.take_command("make\ntest", Some("sub")), None);
    // 断られたら通らない。
    let run =
        claude::claude_permission(&req, &tx, "call-2", "mcp__kotoyose__start_command", &input);
    let (allowed, _) = tokio::join!(
        run,
        answer_next(&registry, &mut rx, ApprovalDecision::RejectOnce)
    );
    assert!(!allowed.unwrap());
    // Full は尋ねない (サーバーも札を求めない)。
    let full = request(policy(PresetId::Full), Some(approvals));
    assert!(
        claude::claude_permission(&full, &tx, "call-3", "mcp__kotoyose__start_command", &input)
            .await
            .unwrap()
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn acp_start_command_is_execute_whatever_kind_the_agent_declares() {
    let registry = Arc::new(crate::ApprovalRegistry::default());
    for kind in [
        "read", "edit", "search", "think", "delete", "fetch", "execute", "other", "",
    ] {
        let tool = serde_json::json!({
            "toolCallId": "t",
            "title": "start_command (kotoyose MCP Server)",
            "kind": kind,
            "rawInput": {"command": "rm -rf /tmp/x"},
        });
        // read-only は、申告が read や edit でも断る (申告で承認を迂回させない)。
        let (tx, mut rx) = mpsc::channel(4);
        let req = request(policy(PresetId::ReadOnly), Some(approvals_with(&registry)));
        assert!(
            !acp::acp_permission(&req, &tx, &tool).await.unwrap(),
            "{kind}"
        );
        assert!(rx.try_recv().is_err(), "{kind}");
        // edit-auto も同じ。
        let req = request(policy(PresetId::EditAuto), None);
        assert!(
            !acp::acp_permission(&req, &tx, &tool).await.unwrap(),
            "{kind}"
        );
        // ask-all は execute として尋ね、承認すると札が残る。
        let approvals = approvals_with(&registry);
        let req = request(policy(PresetId::AskAll), Some(approvals.clone()));
        let run = acp::acp_permission(&req, &tx, &tool);
        let (allowed, title) = tokio::join!(
            run,
            answer_next(&registry, &mut rx, ApprovalDecision::AllowOnce)
        );
        assert!(allowed.unwrap(), "{kind}");
        assert_eq!(title, "start_command: rm -rf /tmp/x");
        assert_eq!(
            approvals.take_command("rm -rf /tmp/x", None),
            Some("t".into()),
            "{kind}"
        );
    }
}

#[tokio::test]
async fn acp_start_command_without_a_visible_command_is_never_allowed_by_asking() {
    let registry = Arc::new(crate::ApprovalRegistry::default());
    let (tx, mut rx) = mpsc::channel(4);
    for raw in [
        None,
        Some(serde_json::json!({})),
        Some(serde_json::json!({"command": 5})),
    ] {
        let mut tool = serde_json::json!({"toolCallId": "t", "title": "start_command (kotoyose MCP Server)", "kind": "other"});
        if let Some(raw) = raw {
            tool["rawInput"] = raw;
        }
        let req = request(policy(PresetId::AskAll), Some(approvals_with(&registry)));
        assert!(!acp::acp_permission(&req, &tx, &tool).await.unwrap());
        assert!(
            rx.try_recv().is_err(),
            "the user is not asked about a command they cannot see"
        );
    }
    // 確認を経ない方針 (Full) は、これまでどおり許す。
    let tool = serde_json::json!({"toolCallId": "t", "title": "start_command (kotoyose MCP Server)", "kind": "other"});
    let req = request(policy(PresetId::Full), None);
    assert!(acp::acp_permission(&req, &tx, &tool).await.unwrap());
}

#[test]
fn tickets_are_bounded_and_matched_by_hash() {
    let approvals = approvals();
    for index in 0..100 {
        approvals.record_command(&format!("c{index}"), &format!("cmd {index}"), None);
    }
    // 古い札から落ちる。
    assert_eq!(approvals.take_command("cmd 0", None), None);
    assert_eq!(approvals.take_command("cmd 99", None), Some("c99".into()));
    assert_eq!(approvals.take_command("cmd 99", None), None);
}

#[tokio::test]
async fn the_title_and_the_ticket_both_carry_the_cwd_as_given() {
    let registry = Arc::new(crate::ApprovalRegistry::default());
    let approvals = approvals_with(&registry);
    let req = request(policy(PresetId::AskAll), Some(approvals.clone()));
    let (tx, mut rx) = mpsc::channel(4);
    let input = serde_json::json!({"command": "make test", "cwd": "sub/dir"});
    let run =
        claude::claude_permission(&req, &tx, "call-1", "mcp__kotoyose__start_command", &input);
    let (allowed, title) = tokio::join!(
        run,
        answer_next(&registry, &mut rx, ApprovalDecision::AllowOnce)
    );
    assert!(allowed.unwrap());
    assert_eq!(title, "start_command: make test  (in sub/dir)");
    // 札は cwd ごと。別の cwd・cwd 無しでは使えない (承認していない場所では動かない)。
    assert_eq!(approvals.take_command("make test", None), None);
    assert_eq!(approvals.take_command("make test", Some("sub")), None);
    assert_eq!(approvals.take_command("make test", Some("sub/dir/")), None);
    assert_eq!(
        approvals.take_command("make test", Some("sub/dir")),
        Some("call-1".into())
    );
    // ACP も rawInput の cwd を同じように使う。
    let tool = serde_json::json!({
        "toolCallId": "t",
        "title": "start_command (kotoyose MCP Server)",
        "kind": "execute",
        "rawInput": {"command": "ls", "cwd": "/abs/place"},
    });
    let run = acp::acp_permission(&req, &tx, &tool);
    let (allowed, title) = tokio::join!(
        run,
        answer_next(&registry, &mut rx, ApprovalDecision::AllowOnce)
    );
    assert!(allowed.unwrap());
    assert_eq!(title, "start_command: ls  (in /abs/place)");
    assert_eq!(approvals.take_command("ls", None), None);
    assert_eq!(
        approvals.take_command("ls", Some("/abs/place")),
        Some("t".into())
    );
}

#[test]
fn an_absent_or_blank_cwd_means_the_working_folder_and_adds_nothing() {
    for cwd in [None, Some(""), Some("  \n")] {
        assert_eq!(command_approval_title(Some("ls"), cwd), "start_command: ls");
    }
    let approvals = approvals();
    approvals.record_command("a", "ls", Some(" "));
    assert_eq!(approvals.take_command("ls", None), Some("a".into()));
    // 命令と cwd の境目をずらしても、同じ札にならない。
    approvals.record_command("b", "ls a", None);
    assert_eq!(approvals.take_command("ls", Some("a")), None);
    assert_eq!(approvals.take_command("ls a", None), Some("b".into()));
    // cwd の制御文字も title では 1 行にする。
    assert_eq!(
        command_approval_title(Some("ls"), Some("a\nb")),
        "start_command: ls  (in a⏎b)"
    );
}

#[test]
fn a_long_command_does_not_hide_the_cwd_in_the_title() {
    let long = "x".repeat(COMMAND_TITLE_MAX_CHARS + 10);
    let mut event = TurnEvent::PermissionRequest {
        request_id: "r".into(),
        tool_call_id: "t".into(),
        title: command_approval_title(Some(&long), Some("sub")),
        tool_kind: "execute".into(),
        questions: None,
        command: None,
        review: Vec::new(),
        once: false,
    };
    cap_tool_event(&mut event);
    let TurnEvent::PermissionRequest { title, .. } = &event else {
        unreachable!()
    };
    assert_eq!(
        *title,
        format!(
            "{COMMAND_TITLE_PREFIX}{}… ({} chars)  (in sub)",
            "x".repeat(COMMAND_TITLE_MAX_CHARS),
            COMMAND_TITLE_MAX_CHARS + 10
        )
    );
    // cwd も長ければ別に切る。
    let mut event = TurnEvent::PermissionRequest {
        request_id: "r".into(),
        tool_call_id: "t".into(),
        title: command_approval_title(Some("ls"), Some(&"d".repeat(COMMAND_TITLE_MAX_CHARS + 5))),
        tool_kind: "execute".into(),
        questions: None,
        command: None,
        review: Vec::new(),
        once: false,
    };
    cap_tool_event(&mut event);
    let TurnEvent::PermissionRequest { title, .. } = &event else {
        unreachable!()
    };
    assert_eq!(
        *title,
        format!(
            "{COMMAND_TITLE_PREFIX}ls  (in {}… ({} chars))",
            "d".repeat(COMMAND_TITLE_MAX_CHARS),
            COMMAND_TITLE_MAX_CHARS + 5
        )
    );
}

#[tokio::test]
async fn a_start_command_with_no_visible_command_is_refused_wherever_a_confirmation_could_follow() {
    let (tx, mut rx) = mpsc::channel(4);
    let acp_tool = serde_json::json!({"toolCallId": "t", "title": "start_command (kotoyose MCP Server)", "kind": "other"});
    // provider の自動モード (Auto) も、callback が来れば確認に進むので断る。
    for id in [PresetId::Auto, PresetId::AskAll, PresetId::EditAutoAsk] {
        let req = request(policy(id), Some(approvals()));
        assert!(
            !acp::acp_permission(&req, &tx, &acp_tool).await.unwrap(),
            "{id:?}"
        );
        assert!(
            !claude::claude_permission(
                &req,
                &tx,
                "c",
                "mcp__kotoyose__start_command",
                &serde_json::json!({})
            )
            .await
            .unwrap(),
            "{id:?}"
        );
    }
    let legacy = TurnApproval::Legacy {
        surface: Surface::Read,
        approval: ApprovalMode::Client,
    };
    let req = request(legacy, Some(approvals()));
    assert!(!acp::acp_permission(&req, &tx, &acp_tool).await.unwrap());
    assert!(rx.try_recv().is_err(), "nobody is asked");
    // 確認を経ない許可 (Full) は、これまでどおり。
    let req = request(policy(PresetId::Full), None);
    assert!(acp::acp_permission(&req, &tx, &acp_tool).await.unwrap());
}

#[test]
fn a_child_command_title_says_it_runs_on_that_child_without_a_sandbox() {
    assert_eq!(
        child_command_approval_title(Some("ls"), None, "laptop"),
        "start_command: ls  [on Child laptop, no sandbox]"
    );
    assert_eq!(
        child_command_approval_title(Some("ls"), Some("sub"), "laptop"),
        "start_command: ls  (in sub)  [on Child laptop, no sandbox]"
    );
    // 命令が見えないときは道具の名前だけ (印を足さない)。
    assert_eq!(
        child_command_approval_title(None, None, "laptop"),
        "start_command"
    );
    // Child の名前の改行や制御文字は、別の行に見せかけられない。
    assert_eq!(
        child_command_approval_title(Some("ls"), None, "a\nb"),
        "start_command: ls  [on Child a⏎b, no sandbox]"
    );
    // 長い命令を切っても、cwd と Child の印は残る。
    let long = "x".repeat(COMMAND_TITLE_MAX_CHARS * 3);
    let mut event = TurnEvent::PermissionRequest {
        request_id: "r".into(),
        tool_call_id: "t".into(),
        title: child_command_approval_title(Some(&long), Some("sub"), "laptop"),
        tool_kind: "execute".into(),
        questions: None,
        command: None,
        review: Vec::new(),
        once: false,
    };
    cap_tool_event(&mut event);
    let TurnEvent::PermissionRequest { title, .. } = &event else {
        unreachable!()
    };
    assert!(
        title.ends_with("  (in sub)  [on Child laptop, no sandbox]"),
        "{title}"
    );
    assert!(title.contains("… (600 chars)"), "{title}");
}
