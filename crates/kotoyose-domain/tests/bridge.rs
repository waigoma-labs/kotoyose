//! auth.kind: bridge。Claude Code を OpenAI 互換の接続へ向ける接続の設定と検証。
use kotoyose_domain::{resolve::*, *};

const NV: &str = "version: 2
connections:
  nv:
    driver: openai
    provider: nvidia
    data_policy: training_allowed
    auth: {kind: api_key, base_url: 'https://example.invalid/v1', secret: nv-key}
";

fn parse(extra: &str) -> Result<ConfigV2, DomainError> {
    ConfigV2::from_yaml_str(&format!("{NV}{extra}"))
}

fn err(extra: &str) -> String {
    parse(extra).expect_err(extra).to_string()
}

const BRIDGE: &str = "  nv-claude: {driver: claude, auth: {kind: bridge, connection: nv}}\n";

#[test]
fn bridge_parses_and_inherits_provider_and_policy() {
    let c = parse(BRIDGE).unwrap();
    let nv = &c.connections["nv"];
    let b = &c.connections["nv-claude"];
    assert_eq!(b.provider.as_deref(), Some("nvidia"));
    assert_eq!(b.data_policy, nv.data_policy);
    assert_eq!(b.data_policy, DataPolicy::TrainingAllowed);
    assert!(b.auth.key_entries().is_empty());
    assert!(b.auth.allows_training_workspace());
    let again = ConfigV2::from_yaml_str(&c.to_yaml_string().unwrap()).unwrap();
    assert!(again == c);
}

#[test]
fn bridge_rejects_bad_targets() {
    for extra in [
        "  b: {driver: claude, auth: {kind: bridge, connection: missing}}\n",
        "  b: {driver: claude, auth: {kind: bridge, connection: c}}\n  c: {driver: claude, auth: {kind: subscription}}\n",
        "  b: {driver: claude, auth: {kind: bridge, connection: c}}\n  c: {driver: openai, auth: {kind: subscription}}\n",
        "  b: {driver: claude, auth: {kind: bridge, connection: c}}\n  c: {driver: claude, auth: {kind: bridge, connection: nv}}\n",
        "  b: {driver: openai, auth: {kind: bridge, connection: nv}}\n",
        "  b: {driver: claude, on: 'child:pc', auth: {kind: bridge, connection: nv}}\n",
    ] {
        assert!(err(extra).contains("bridge"), "{extra}");
    }
    parse("  b: {driver: claude, on: isolated, auth: {kind: bridge, connection: nv}}\n").unwrap();
}

#[test]
fn combo_candidate_on_bridge_cannot_name_a_key() {
    let extra = format!(
        "{BRIDGE}pools:\n  fast:\n    candidates:\n      - {{model: nvidia/x, connection: nv-claude, key: main}}\n"
    );
    assert!(err(&extra).contains("bridge"));
}

#[test]
fn bridge_tools_default_and_override() {
    let tools = |t: &str| {
        let c = parse(&format!(
            "  b: {{driver: claude, auth: {{kind: bridge, connection: nv{t}}}}}\n"
        ))
        .unwrap();
        c.connections["b"].auth.bridge_tools()
    };
    assert_eq!(
        tools(""),
        Some(DEFAULT_BRIDGE_TOOLS.iter().map(|s| s.to_string()).collect())
    );
    assert_eq!(tools(", tools: []"), None);
    assert_eq!(tools(", tools: [Read]"), Some(vec!["Read".to_string()]));
    assert_eq!(c_none(), None);
}

fn c_none() -> Option<Vec<String>> {
    parse("").unwrap().connections["nv"].auth.bridge_tools()
}

#[test]
fn bridge_sorts_after_plain_connections() {
    let c = parse(BRIDGE).unwrap();
    let options = model_connection_options(&c, "nvidia/x");
    assert_eq!(options[0].name, "nv");
    assert_eq!(options[1].name, "nv-claude");
    assert_eq!(options[1].auth, AuthKind::Bridge);
}

#[test]
fn bridge_does_not_break_model_effort() {
    let extra = format!("{BRIDGE}models:\n  nvidia/x: {{effort: low}}\n");
    let c = parse(&extra).unwrap();
    assert_eq!(model_driver(&c, "nvidia/x"), Some(Driver::Openai));
}

#[test]
fn bridge_accepts_allowlisted_env() {
    let with = |env: &str| {
        parse(&format!(
            "  b: {{driver: claude, auth: {{kind: bridge, connection: nv}}, env: {{{env}}}}}\n"
        ))
    };
    with("API_TIMEOUT_MS: '600000'").unwrap();
    with("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1'").unwrap();
    assert!(with("PATH: /x").is_err());
}
