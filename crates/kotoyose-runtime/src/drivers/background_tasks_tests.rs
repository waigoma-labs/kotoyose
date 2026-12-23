//! `disable_background_tasks` の turn だけ、claude の CLI 自身の裏実行を止める環境変数を付ける。
use super::reserved_tool_tests::bare;
use super::*;
use crate::isolation;
use claude::ClaudeDriver;
use kotoyose_domain::{
    AuthConfig,
    approval::{ApprovalPolicy, PresetId, TurnApproval},
};

const ENV: &str = "CLAUDE_CODE_DISABLE_BACKGROUND_TASKS";

fn request(disable: bool) -> TurnRequest {
    let mut req = bare(
        TurnApproval::Policy(ApprovalPolicy::preset(PresetId::Full)),
        None,
    );
    req.model = "m".into();
    req.disable_background_tasks = disable;
    req
}

fn driver(binary: &str) -> ClaudeDriver {
    let mut driver = ClaudeDriver::new(AuthConfig::Subscription {
        config_dir: None,
        home: None,
    });
    driver.binary = binary.into();
    driver
}

fn env_of(cmd: &tokio::process::Command) -> Option<String> {
    cmd.as_std()
        .get_envs()
        .find(|(key, _)| *key == ENV)
        .and_then(|(_, value)| value.map(|v| v.to_string_lossy().into_owned()))
}

#[test]
fn only_a_turn_that_can_start_commands_loses_the_clis_background_tasks() {
    let command = |disable| {
        driver("/bin/true")
            .command(&request(disable), true, None)
            .unwrap()
    };
    assert_eq!(env_of(&command(true)).as_deref(), Some("1"));
    assert_eq!(env_of(&command(false)), None);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_variable_reaches_the_cli_inside_the_sandbox() {
    if !isolation::bwrap_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("cli");
    std::fs::write(
        &cli,
        format!("#!/bin/sh\nprintf '%s' \"${{{ENV}-unset}}\"\n"),
    )
    .unwrap();
    std::fs::set_permissions(&cli, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    for (disable, expected) in [(true, "1"), (false, "unset")] {
        let mut req = request(disable);
        req.isolated = true;
        let output = driver(cli.to_str().unwrap())
            .command(&req, true, None)
            .unwrap()
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
    }
}
