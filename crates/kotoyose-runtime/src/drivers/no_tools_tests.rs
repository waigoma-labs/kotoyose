//! 使える道具を絞った turn (`only_tools`。サイドチャット) の起動と応答。1 回呼び出し (`oneshot`) と違い、セッションは残り、
//! 作業フォルダの CLAUDE.md は元の会話と同じに読む。
use super::*;
use crate::{AgentDriver, OneShotControl};
use claude::ClaudeDriver;
use kotoyose_domain::{
    AuthConfig,
    approval::{ApprovalPolicy, PresetId, TurnApproval},
};
use kotoyose_protocol::rewind::ForkFrom;

fn request(limited: bool) -> TurnRequest {
    TurnRequest {
        conversation_key: "side".into(),
        alias_name: "a".into(),
        model: "m".into(),
        messages: Vec::new(),
        cwd: Some("/srv/work".into()),
        reasoning_effort: Some("high".into()),
        // 承認の preset が auto でも、道具なしの turn は provider の auto モードを使わない。
        approval: TurnApproval::Policy(ApprovalPolicy::preset(PresetId::Auto)),
        timeout_seconds: 30,
        fork_from: None,
        turn_reference: Default::default(),
        resume_session_id: None,
        system_prompt: Some("sys".into()),
        mcps: Default::default(),
        resolved_secret: Some("key".into()),
        approvals: None,
        isolated: false,
        read_only_mounts: Vec::new(),
        file_dirs: Default::default(),
        rate_limits: None,
        // 呼び出し側が何を足しても、道具なしが勝つ。
        claude_tools: Some(vec!["Bash".into()]),
        claude_disallowed_tools: Vec::new(),
        disable_background_tasks: false,
        claude_config_dir: None,
        session_restarted: Default::default(),
        oneshot: None,
        only_tools: limited.then(Vec::new),
        steer: None,
    }
}

fn args(req: &TurnRequest, mcp: Option<&tempfile::NamedTempFile>) -> Vec<String> {
    let driver = ClaudeDriver::new(AuthConfig::Subscription {
        config_dir: None,
        home: None,
    });
    driver
        .command(req, true, mcp)
        .unwrap()
        .as_std()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

fn value_of<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let at = args.iter().position(|arg| arg == flag)?;
    args.get(at + 1).map(String::as_str)
}

fn has(args: &[String], flag: &str) -> bool {
    args.iter().any(|arg| arg == flag)
}

#[test]
fn a_turn_without_tools_launches_with_no_tools_but_keeps_its_session() {
    let mcp = tempfile::NamedTempFile::new().unwrap();
    let mut req = request(true);
    req.fork_from = Some(ForkFrom {
        session_id: "parent".into(),
        at: Some("turn-1".into()),
    });
    // MCP を渡されても使わせない。
    let launched = args(&req, Some(&mcp));
    assert_eq!(value_of(&launched, "--tools"), Some(""));
    assert!(has(&launched, "--disable-slash-commands"));
    // `Read` を禁じると作業フォルダの CLAUDE.md まで読まれなくなる。`@パス` は本文の側で止める。
    assert!(!has(&launched, "--disallowedTools"));
    assert!(has(&launched, "--strict-mcp-config"));
    assert!(!has(&launched, "--mcp-config"));
    assert!(!has(&launched, "--permission-mode"));
    assert!(!has(&launched, "--no-session-persistence"));
    assert!(has(&launched, "--fork-session"));
    assert_eq!(value_of(&launched, "--resume"), Some("parent"));
    assert_eq!(value_of(&launched, "--effort"), Some("high"));
    // 元の会話と同じ作業フォルダの CLAUDE.md を読む (oneshot は読まない)。
    assert_eq!(value_of(&launched, "--add-dir"), Some("/srv/work"));

    // 一覧があれば、その道具だけを出す。
    req.only_tools = Some(vec!["Read".into(), "WebSearch".into()]);
    let reading = args(&req, Some(&mcp));
    assert_eq!(value_of(&reading, "--tools"), Some("Read,WebSearch"));
    assert!(!has(&reading, "--mcp-config") && has(&reading, "--disable-slash-commands"));

    let mut oneshot = request(false);
    oneshot.oneshot = Some(OneShotControl);
    let oneshot = args(&oneshot, None);
    assert!(has(&oneshot, "--no-session-persistence"));
    assert_eq!(value_of(&oneshot, "--disallowedTools"), Some("Read(//**)"));
    assert!(!has(&oneshot, "--add-dir"));

    // 指定しない turn の引数は変わらない。
    let usual = args(&request(false), Some(&mcp));
    assert_eq!(value_of(&usual, "--tools"), Some("Bash"));
    assert!(has(&usual, "--mcp-config"));
    assert_eq!(value_of(&usual, "--permission-mode"), Some("auto"));
    assert!(!has(&usual, "--disable-slash-commands"));
    assert!(!has(&usual, "--disallowedTools"));
}

#[test]
fn file_mentions_are_made_inert_but_addresses_are_kept() {
    let inert = claude::inert_mentions;
    assert_eq!(inert("user: @/etc/hosts"), "user: @\u{200b}/etc/hosts");
    assert_eq!(inert("@\"/a b\"\n@r"), "@\u{200b}\"/a b\"\n@\u{200b}r");
    assert_eq!(inert("これ@x (@y)"), "これ@\u{200b}x (@\u{200b}y)");
    assert_eq!(inert("me@host"), "me@host");
}

/// CLI が道具の許可や質問を求めたら、一覧だけで答える (承認の窓は出さない)。
#[cfg(unix)]
#[tokio::test]
async fn a_tool_request_in_a_limited_turn_is_decided_by_the_list() {
    assert_eq!(decisions(&[]).await, ["deny", "deny"]);
    assert_eq!(decisions(&["Read"]).await, ["allow", "deny"]);
}

/// 許す道具が `only` のとき、`Read` と質問の求めへの答え。
#[cfg(unix)]
async fn decisions(only: &[&str]) -> Vec<String> {
    use futures_util::StreamExt;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("answers.jsonl");
    let prompt = dir.path().join("prompt.json");
    let script = dir.path().join("fake-claude.sh");
    // 標準入力の行を残しながら、道具の許可と質問を 1 件ずつ求めてから終わる CLI の代わり。
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
read -r init
printf '%s\n' '{{"type":"control_response","response":{{"subtype":"success","request_id":"init"}}}}'
read -r prompt
printf '%s\n' "$prompt" > '{prompt}'
printf '%s\n' '{{"type":"control_request","request_id":"r1","request":{{"subtype":"can_use_tool","tool_name":"Read","tool_use_id":"t1","input":{{"file_path":"/etc/passwd"}}}}}}'
read -r first
printf '%s\n' "$first" >> '{log}'
printf '%s\n' '{{"type":"control_request","request_id":"r2","request":{{"subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"t2","input":{{"questions":[]}}}}}}'
read -r second
printf '%s\n' "$second" >> '{log}'
printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"session_id":"s"}}'
"#,
            log = log.display(),
            prompt = prompt.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut driver = ClaudeDriver::new(AuthConfig::Subscription {
        config_dir: None,
        home: None,
    });
    driver.binary = script.to_string_lossy().into_owned();
    let mut req = request(true);
    req.only_tools = Some(only.iter().map(|tool| (*tool).to_owned()).collect());
    req.cwd = None;
    req.messages = vec![kotoyose_protocol::ChatMessage {
        role: "user".into(),
        content: kotoyose_protocol::MessageContent::Text("read @/etc/hosts".into()),
    }];
    let events: Vec<_> = driver.run_turn(req).await.unwrap().collect().await;
    let answers = std::fs::read_to_string(&log).unwrap_or_default();
    let answers: Vec<serde_json::Value> = answers
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(answers.len(), 2, "{events:?}");
    let sent = std::fs::read_to_string(&prompt).unwrap();
    assert!(sent.contains("@\u{200b}/etc/hosts"), "{sent}");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, kotoyose_domain::TurnEvent::PermissionRequest { .. })),
        "{events:?}"
    );
    answers
        .iter()
        .map(|answer| {
            answer["response"]["response"]["behavior"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

/// 道具を確実に絞れない driver は、黙っていつもの道具で走らせない。
#[tokio::test]
async fn drivers_that_cannot_remove_tools_refuse_the_turn() {
    let auth = || AuthConfig::Subscription {
        config_dir: None,
        home: None,
    };
    let codex = codex::CodexDriver::new(auth());
    let error = codex.run_turn(request(true)).await.err().expect("refused");
    assert!(error.to_string().contains("limit the tools"), "{error}");
}
