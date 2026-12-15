//! 学習されうる接続への引き継ぎ: 同じ提供元の自動許可と、引き継ぎの承諾。
use kotoyose_domain::*;
use kotoyose_domain::{SourceRun, check_handoff_row};

const CONFIG: &str = "version: 2
connections:
  nv: {driver: openai, provider: nvidia, data_policy: training_allowed, auth: {kind: api_key, base_url: 'https://example.invalid/v1', secret: k}}
  nv-claude: {driver: claude, auth: {kind: bridge, connection: nv}}
  other: {driver: openai, provider: other, data_policy: training_allowed, auth: {kind: api_key, base_url: 'https://example.invalid/v1', secret: k}}
  private: {driver: claude, provider: nvidia, auth: {kind: subscription}}
aliases:
  glm: {connection: nv-claude, model: glm}
  nemo: {connection: nv, model: nemo}
  safe: {connection: private, model: sonnet}
  foreign: {connection: other, model: x}
";

fn config() -> ConfigV2 {
    ConfigV2::from_yaml_str(CONFIG).unwrap()
}

fn run(provider: &str, data_policy: DataPolicy) -> SourceRun {
    SourceRun {
        provider: provider.into(),
        data_policy,
    }
}

fn ok(target: &str, run: Option<&SourceRun>, consent: bool) -> bool {
    check_handoff_row(&config(), target, None, run, consent).is_ok()
}

#[test]
fn same_provider_training_run_may_move_to_a_bridge_of_that_provider() {
    let nv = run("nvidia", DataPolicy::TrainingAllowed);
    assert!(ok("glm", Some(&nv), false), "openai source to bridge");
    assert!(ok("nemo", Some(&nv), false));
    assert!(ok("glm", Some(&run("nvidia", DataPolicy::Unknown)), false));
}

#[test]
fn other_provider_or_unrecorded_run_still_needs_origin_or_consent() {
    assert!(!ok(
        "glm",
        Some(&run("other", DataPolicy::TrainingAllowed)),
        false
    ));
    assert!(!ok(
        "foreign",
        Some(&run("nvidia", DataPolicy::TrainingAllowed)),
        false
    ));
    // 記録のない行は origin だけで判定する。
    assert!(!ok("glm", None, false));
    assert!(check_handoff_row(&config(), "glm", Some("personal"), None, false).is_ok());
}

#[test]
fn a_no_training_source_gives_no_provider_exemption() {
    assert!(!ok(
        "glm",
        Some(&run("nvidia", DataPolicy::NoTraining)),
        false
    ));
}

#[test]
fn no_training_targets_are_always_allowed() {
    assert!(ok("safe", None, false));
}

#[test]
fn consent_allows_a_training_target() {
    assert!(ok("foreign", None, true));
    assert!(ok(
        "glm",
        Some(&run("other", DataPolicy::TrainingAllowed)),
        true
    ));
    assert!(check_handoff_row(&config(), "missing", None, None, true).is_err());
}

#[test]
fn a_combo_target_needs_every_runnable_candidate() {
    let mut yaml = CONFIG.replace(
        "aliases:",
        "places:\n  host: {on: host}\npools:\n  mix:\n    candidates:\n      - {model: nvidia/m1}\n      - {model: other/m2}\naliases:\n  lead: {compose: {model: mix, place: host}}",
    );
    yaml.push('\n');
    let config = ConfigV2::from_yaml_str(&yaml).unwrap();
    let nv = run("nvidia", DataPolicy::TrainingAllowed);
    assert!(check_handoff_row(&config, "lead", None, Some(&nv), false).is_err());
    assert!(check_handoff_row(&config, "lead", None, Some(&nv), true).is_ok());
}
