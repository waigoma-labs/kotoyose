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
        file_dirs: Default::default(),
        rate_limits: None,
        claude_tools: None,
        claude_disallowed_tools: Vec::new(),
        disable_background_tasks: false,
        claude_config_dir: dir.map(Into::into),
        session_restarted: Default::default(),
        oneshot: None,
        only_tools: None,
        steer: None,
    }
}

fn driver(auth: AuthConfig) -> ClaudeDriver {
    ClaudeDriver {
        artifacts: false,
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
fn only_the_projects_directory_is_bound_and_the_config_dir_is_fresh() {
    if !isolation::bwrap_available() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let dir = crate::session_store::config_dir(base.path(), "conv", "owner").unwrap();
    // モデルが置いた設定や hook は、次の実行へ持ち込まれない。
    std::fs::write(dir.join("settings.json"), "{}").unwrap();
    std::fs::write(dir.join("CLAUDE.md"), "x").unwrap();
    let cmd = driver(api_key())
        .command(&request(Some(&dir)), true, None)
        .unwrap();
    let args = args(&cmd);
    let projects = dir.join("projects").to_string_lossy().into_owned();
    let target = format!("{}/projects", isolation::SESSION_CONFIG_DIR);
    assert!(
        args.windows(3)
            .any(|a| a[0] == "--bind" && a[1] == projects && a[2] == target),
        "{args:?}"
    );
    // 書込可能な bind は projects だけ (cwd なし)。置き場の他のファイルや ~/.claude は見えない。
    assert_eq!(args.iter().filter(|a| *a == "--bind").count(), 1);
    assert!(!args.iter().any(|a| a == &dir.to_string_lossy()));
    assert!(!args.iter().any(|a| a.contains("settings.json")));
    assert!(!args.iter().any(|a| a.contains(".claude")));
    assert!(!args.iter().any(|a| a == &base.path().to_string_lossy()));
    assert_eq!(
        config_env(&cmd).as_deref(),
        Some(isolation::SESSION_CONFIG_DIR)
    );
}

#[test]
fn unsafe_session_dir_is_refused() {
    if !isolation::bwrap_available() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    // projects が無い・symlink・資格情報を含む場所はどれも拒否する。
    let bare = base.path().join("bare");
    std::fs::create_dir(&bare).unwrap();
    assert!(
        driver(api_key())
            .command(&request(Some(&bare)), true, None)
            .is_err()
    );
    let linked = base.path().join("linked");
    std::fs::create_dir(&linked).unwrap();
    std::os::unix::fs::symlink(base.path(), linked.join("projects")).unwrap();
    assert!(
        driver(api_key())
            .command(&request(Some(&linked)), true, None)
            .is_err()
    );
    let keyed = base.path().join("keyed");
    std::fs::create_dir_all(keyed.join("projects")).unwrap();
    std::fs::write(keyed.join("projects/master.key"), "k").unwrap();
    assert!(
        driver(api_key())
            .command(&request(Some(&keyed)), true, None)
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
    // 認証ディレクトリを持つ接続は従来どおり (会話ディレクトリは使わない)。隔離は bwrap がある環境だけ確かめる。
    if isolation::bwrap_available() {
        let cmd = driver(subscription)
            .command(&request(Some(&dir)), true, None)
            .unwrap();
        assert_eq!(
            config_env(&cmd).as_deref(),
            Some(&*auth.path().to_string_lossy())
        );
    }
    // 隔離しない実行は会話ディレクトリを公開せず、設定も渡さない。
    let mut plain = request(None);
    plain.isolated = false;
    let cmd = driver(api_key()).command(&plain, true, None).unwrap();
    assert_eq!(config_env(&cmd), None);
}
