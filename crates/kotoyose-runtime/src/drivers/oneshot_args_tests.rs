//! claude の起動引数: 1 回呼び出し (`oneshot`) のときだけ道具ゼロ・セッションなし・作業フォルダの文書なしになり、
//! 通常の turn の引数は一切変わらない。
use super::*;
use crate::OneShotControl;
use claude::ClaudeDriver;
use kotoyose_domain::{ApprovalMode, AuthConfig, Surface, approval::TurnApproval};

const CLAUDE_MD_ENV: &str = "CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD";

fn request(cwd: Option<&str>, oneshot: Option<OneShotControl>) -> TurnRequest {
    TurnRequest {
        conversation_key: String::new(),
        alias_name: String::new(),
        model: "m".into(),
        messages: Vec::new(),
        cwd: cwd.map(Into::into),
        reasoning_effort: None,
        approval: TurnApproval::Legacy {
            surface: Surface::Read,
            approval: ApprovalMode::Auto,
        },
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
        claude_tools: None,
        claude_disallowed_tools: Vec::new(),
        disable_background_tasks: false,
        claude_config_dir: None,
        session_restarted: Default::default(),
        oneshot,
        only_tools: None,
        steer: None,
    }
}

fn driver() -> ClaudeDriver {
    ClaudeDriver {
        artifacts: false,
        binary: "/bin/true".into(),
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
        env: Default::default(),
    }
}

fn launch(req: &TurnRequest) -> (Vec<String>, bool) {
    let cmd = driver().command(req, true, None).unwrap();
    let args = cmd
        .as_std()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let env = cmd
        .as_std()
        .get_envs()
        .any(|(name, value)| name == CLAUDE_MD_ENV && value.is_some());
    (args, env)
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

const COMMON: [&str; 12] = [
    "--output-format",
    "stream-json",
    "--input-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--permission-prompt-tool",
    "stdio",
    "--model",
    "m",
    "--setting-sources",
    "",
];

#[test]
fn a_oneshot_is_always_toolless_and_passes_the_three_flags_and_no_project_docs() {
    let (args, env) = launch(&request(Some("/tmp/work"), Some(OneShotControl)));
    let mut expected = strings(&COMMON);
    expected.extend(strings(&[
        "--strict-mcp-config",
        "--system-prompt",
        "sys",
        "--tools",
        "",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--disallowedTools",
        "Read(//**)",
    ]));
    assert_eq!(args, expected);
    assert!(!args.iter().any(|arg| arg == "--add-dir"));
    assert!(!env, "{CLAUDE_MD_ENV} must not be set");
}

#[test]
fn a_toolless_oneshot_ignores_the_tool_selection() {
    let mut req = request(Some("/tmp/work"), Some(OneShotControl));
    req.claude_tools = Some(vec!["Read".into(), "Bash".into()]);
    let (args, _) = launch(&req);
    let at = args.iter().position(|arg| arg == "--tools").unwrap();
    assert_eq!(args[at + 1], "");
    assert!(!args.iter().any(|arg| arg == "Read" || arg == "Read,Bash"));
}

#[test]
fn attached_file_folders_are_added_directories() {
    let folders = || crate::FileDirs {
        root: "/inbox".into(),
        dirs: vec!["/inbox/a".into(), "/inbox/b".into()],
    };
    let added = |args: &[String]| {
        args.windows(2)
            .filter(|pair| pair[0] == "--add-dir")
            .map(|pair| pair[1].clone())
            .collect::<Vec<_>>()
    };
    let mut req = request(Some("/tmp"), None);
    req.file_dirs = folders();
    assert_eq!(added(&launch(&req).0), ["/tmp", "/inbox/a", "/inbox/b"]);
    // 作業フォルダが無くても渡し、そのフォルダの CLAUDE.md を読ませる指定は足さない。
    let mut req = request(None, None);
    req.file_dirs = folders();
    let (args, env) = launch(&req);
    assert_eq!(added(&args), ["/inbox/a", "/inbox/b"]);
    assert!(!env);
}

#[test]
fn a_normal_turn_keeps_its_arguments_exactly() {
    let mut with_folder = strings(&COMMON);
    with_folder.extend(strings(&[
        "--strict-mcp-config",
        "--system-prompt",
        "sys",
        "--add-dir",
        "/tmp/work",
    ]));
    let (args, env) = launch(&request(Some("/tmp/work"), None));
    assert_eq!(args, with_folder);
    assert!(env);

    let mut without_folder = strings(&COMMON);
    without_folder.extend(strings(&["--strict-mcp-config", "--system-prompt", "sys"]));
    let (args, env) = launch(&request(None, None));
    assert_eq!(args, without_folder);
    assert!(!env);

    // `Some(空)` は今までどおり「指定なし」。道具ゼロの `--tools ""` とは別。
    let mut empty = request(None, None);
    empty.claude_tools = Some(Vec::new());
    assert_eq!(launch(&empty).0, without_folder);
    let mut narrowed = request(None, None);
    narrowed.claude_tools = Some(vec!["Read".into(), "Grep".into()]);
    let (args, _) = launch(&narrowed);
    assert_eq!(args[args.len() - 2..], strings(&["--tools", "Read,Grep"]));
    for flag in ["--disable-slash-commands", "--no-session-persistence"] {
        assert!(!args.iter().any(|arg| arg == flag), "{flag}");
    }
}

/// 受けた要求を覚え、`Done` で session id を返す偽の driver。
struct Recording(std::sync::Mutex<Vec<Option<String>>>);

#[async_trait::async_trait]
impl crate::AgentDriver for Recording {
    async fn run_turn(&self, req: TurnRequest) -> Result<crate::TurnStream, crate::RuntimeError> {
        self.0.lock().unwrap().push(req.resume_session_id.clone());
        Ok(Box::pin(futures_util::stream::iter([
            kotoyose_domain::TurnEvent::Done {
                runtime_session_id: Some("from-the-driver".into()),
                finish_reason: "stop".into(),
            },
        ])))
    }
}

#[tokio::test]
async fn run_oneshot_never_reads_or_writes_the_session_cache() {
    use futures_util::StreamExt;
    let dispatcher = crate::RuntimeDispatcher::default();
    let driver = Recording(Default::default());
    let mut req = request(None, Some(OneShotControl));
    req.conversation_key = "same-key".into();
    dispatcher
        .sessions
        .insert("same-key".into(), "stale".into());
    for _ in 0..2 {
        let stream = crate::RuntimeDispatcher::run_oneshot_with_driver(&driver, req.clone())
            .await
            .unwrap();
        assert_eq!(stream.count().await, 1);
    }
    // 前回のセッションに再開せず、`Done` の session id も書き込まない。
    assert_eq!(*driver.0.lock().unwrap(), [None, None]);
    assert_eq!(
        dispatcher.sessions.get("same-key").as_deref(),
        Some("stale")
    );
    // 通常の turn は今までどおりキャッシュを使う。
    let stream = dispatcher
        .run_with_driver(&driver, request(None, None).tap_key("same-key"))
        .await
        .unwrap();
    assert_eq!(stream.count().await, 1);
    assert_eq!(driver.0.lock().unwrap()[2].as_deref(), Some("stale"));
    assert_eq!(
        dispatcher.sessions.get("same-key").as_deref(),
        Some("from-the-driver")
    );
}

trait TapKey {
    fn tap_key(self, key: &str) -> Self;
}

impl TapKey for TurnRequest {
    fn tap_key(mut self, key: &str) -> Self {
        self.conversation_key = key.into();
        self
    }
}

#[tokio::test]
async fn run_oneshot_refuses_a_resume_a_fork_a_missing_control_and_a_child() {
    let dispatcher = crate::RuntimeDispatcher::default();
    let driver = Recording(Default::default());
    let control = Some(OneShotControl);
    let mut resume = request(None, control);
    resume.resume_session_id = Some("old".into());
    let mut fork = request(None, control);
    fork.fork_from = Some(kotoyose_protocol::rewind::ForkFrom {
        session_id: "old".into(),
        at: None,
    });
    for req in [resume, fork, request(None, None)] {
        assert!(
            crate::RuntimeDispatcher::run_oneshot_with_driver(&driver, req)
                .await
                .is_err()
        );
    }
    assert!(driver.0.lock().unwrap().is_empty());
    let child: kotoyose_domain::Connection =
        serde_yaml_ng::from_str("{driver: claude, on: 'child:win', auth: {kind: subscription}}")
            .unwrap();
    assert!(
        dispatcher
            .run_oneshot(&child, request(None, control), &[])
            .await
            .is_err()
    );
}
