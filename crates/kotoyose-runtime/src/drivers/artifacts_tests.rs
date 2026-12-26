//! 接続の `artifacts` が on の turn だけ、claude に Artifact を使わせる。
use super::reserved_tool_tests::bare;
use super::*;
use claude::{ClaudeDriver, design_command};
use kotoyose_domain::{
    AuthConfig,
    approval::{ApprovalPolicy, PresetId, TurnApproval},
};

fn request(preset: PresetId) -> TurnRequest {
    let mut req = bare(TurnApproval::Policy(ApprovalPolicy::preset(preset)), None);
    req.model = "m".into();
    req
}

fn subscription() -> AuthConfig {
    AuthConfig::Subscription {
        config_dir: None,
        home: None,
    }
}

/// (Artifact を on にする環境変数, 承認を尋ねさせる設定があるか)
fn launched(auth: AuthConfig, artifacts: bool, req: &TurnRequest) -> (Option<String>, bool) {
    let mut driver = ClaudeDriver::new(auth).with_artifacts(artifacts);
    driver.binary = "/bin/true".into();
    let cmd = driver.command(req, true, None).unwrap();
    let env = cmd
        .as_std()
        .get_envs()
        .find(|(key, _)| *key == "CLAUDE_CODE_ARTIFACT")
        .and_then(|(_, value)| value.map(|v| v.to_string_lossy().into_owned()));
    let asks = cmd
        .as_std()
        .get_args()
        .any(|arg| arg.to_string_lossy().contains(r#""ask":["Artifact""#));
    (env, asks)
}

#[test]
fn artifacts_are_offered_only_when_the_connection_turns_them_on() {
    let req = request(PresetId::EditAutoAsk);
    assert_eq!(
        launched(subscription(), true, &req),
        (Some("1".into()), true)
    );
    assert_eq!(launched(subscription(), false, &req), (None, false));
}

#[test]
fn a_policy_that_refuses_other_tools_never_gets_artifacts() {
    for preset in [PresetId::ReadOnly, PresetId::EditAuto] {
        assert_eq!(
            launched(subscription(), true, &request(preset)),
            (None, false)
        );
    }
}

#[test]
fn only_the_provider_review_preset_skips_the_ask_rule() {
    for (preset, asks) in [
        (PresetId::AskAll, true),
        (PresetId::Full, true),
        (PresetId::Auto, false),
    ] {
        assert_eq!(
            launched(subscription(), true, &request(preset)),
            (Some("1".into()), asks)
        );
    }
}

#[test]
fn a_turn_with_limited_tools_or_an_api_key_never_gets_artifacts() {
    let mut limited = request(PresetId::Full);
    limited.only_tools = Some(vec!["Read".into()]);
    assert_eq!(launched(subscription(), true, &limited), (None, false));

    let mut keyed = request(PresetId::Full);
    keyed.resolved_secret = Some("key".into());
    let auth = AuthConfig::ApiKey {
        secret: None,
        env: None,
        base_url: None,
        keys: None,
    };
    assert_eq!(launched(auth, true, &keyed), (None, false));
}

#[test]
fn only_a_message_that_starts_with_design_is_sent_as_a_command() {
    assert_eq!(
        design_command("user: /design a settings page"),
        Some("/design a settings page")
    );
    assert_eq!(design_command("user: /design"), Some("/design"));
    for text in [
        "user: /design-sync",
        "user: /clear",
        "user: use /design",
        "system: /design x",
    ] {
        assert_eq!(design_command(text), None, "{text}");
    }
}
