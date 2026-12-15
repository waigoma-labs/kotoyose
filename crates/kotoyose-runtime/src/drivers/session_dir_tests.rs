//! 隔離した claude の会話ディレクトリは、その 1 つだけを書込可能で公開し `CLAUDE_CONFIG_DIR` に渡す。
use super::*;
use crate::isolation;
use claude::ClaudeDriver;
use kotoyose_domain::{ApprovalMode, AuthConfig, Surface, approval::TurnApproval};

fn request(dir: Option<&std::path::Path>) -> TurnRequest {
    TurnRequest {
        conversation_key: String::new(),
        alias_name: String::new(),
        model: "m".into(),
        messages: Vec::new(),
        cwd: None,
        reasoning_effort: None,
        approval: TurnApproval::Legacy {
            surface: Surface::Read,
            approval: ApprovalMode::Auto,
        },
        timeout_seconds: 30,
        fork_from: None,
        turn_reference: Default::default(),
        resume_session_id: None,
        system_prompt: None,
        mcps: Default::default(),
        resolved_secret: Some("key".into()),
        approvals: None,
        isolated: true,
        read_only_mounts: Vec::new(),
        rate_limits: None,
        claude_tools: None,
        claude_config_dir: dir.map(Into::into),
        session_restarted: Default::default(),
    }
}

fn driver(auth: AuthConfig) -> ClaudeDriver {
    ClaudeDriver {
        binary: "/bin/true".into(),
        auth,
        env: Default::default(),
    }
}

fn api_key() -> AuthConfig {
    AuthConfig::ApiKey {
        secret: None,
        env: None,
        base_url: Some("http://127.0.0.1:1".into()),
        keys: None,
    }
}

fn args(cmd: &tokio::process::Command) -> Vec<String> {
    cmd.as_std()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

fn config_env(cmd: &tokio::process::Command) -> Option<String> {
    cmd.as_std()
        .get_envs()
        .find(|(key, _)| *key == "CLAUDE_CONFIG_DIR")
        .and_then(|(_, value)| value.map(|v| v.to_string_lossy().into_owned()))
}

#[test]
fn session_dir_is_the_only_writable_mount_and_the_config_dir() {
    if !isolation::bwrap_available() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let dir = crate::session_store::config_dir(base.path(), "conv", "owner").unwrap();
    let cmd = driver(api_key())
        .command(&request(Some(&dir)), true, None)
        .unwrap();
    let args = args(&cmd);
    let path = dir.to_string_lossy();
    assert!(
        args.windows(3)
            .any(|a| a[0] == "--bind" && a[1] == path && a[2] == path),
        "{args:?}"
    );
    // 書込可能な bind は会話ディレクトリだけ (cwd なし)。他の会話や ~/.claude は見えない。
    assert_eq!(args.iter().filter(|a| *a == "--bind").count(), 1);
    assert!(!args.iter().any(|a| a.contains(".claude")));
    assert!(!args.iter().any(|a| a == &base.path().to_string_lossy()));
    assert_eq!(config_env(&cmd).as_deref(), Some(&*path));
}

#[test]
fn unsafe_session_dir_is_refused() {
    if !isolation::bwrap_available() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    std::fs::write(base.path().join("master.key"), "k").unwrap();
    assert!(
        driver(api_key())
            .command(&request(Some(base.path())), true, None)
            .is_err()
    );
    assert!(
        driver(api_key())
            .command(&request(Some(&base.path().join("missing"))), true, None)
            .is_err()
    );
}

#[test]
fn auth_directory_wins_and_unisolated_runs_keep_their_shape() {
    let base = tempfile::tempdir().unwrap();
    let dir = crate::session_store::config_dir(base.path(), "conv", "owner").unwrap();
    let auth = tempfile::tempdir().unwrap();
    let subscription = AuthConfig::Subscription {
        config_dir: Some(auth.path().to_string_lossy().into()),
        home: None,
    };
    // 認証ディレクトリを持つ接続は従来どおり (会話ディレクトリは使わない)。
    let cmd = driver(subscription)
        .command(&request(Some(&dir)), true, None)
        .unwrap();
    assert_eq!(
        config_env(&cmd).as_deref(),
        Some(&*auth.path().to_string_lossy())
    );
    // 隔離しない実行は会話ディレクトリを公開せず、設定も渡さない。
    let mut plain = request(None);
    plain.isolated = false;
    let cmd = driver(api_key()).command(&plain, true, None).unwrap();
    assert_eq!(config_env(&cmd), None);
}
