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

mod source_policy {
    use DataPolicy::{NoTraining as N, TrainingAllowed as T, Unknown as U};
    use kotoyose_domain::{DataPolicy, HandoffSources, effective_source_policy, policy_allows};

    #[test]
    fn policy_allows_is_the_three_by_three_table() {
        // (source, target, expected)
        let table = [
            (N, N, true),
            (N, T, false),
            (N, U, false),
            (T, N, true),
            (T, T, true),
            (T, U, false),
            (U, N, true),
            (U, T, true),
            (U, U, true),
        ];
        for (source, target, expected) in table {
            assert_eq!(
                policy_allows(source, target),
                expected,
                "{source:?} -> {target:?}"
            );
        }
    }

    fn handoff(
        turns_total: usize,
        has_origins: bool,
        runs: &[Option<DataPolicy>],
    ) -> HandoffSources {
        HandoffSources {
            turns_total,
            has_origins,
            run_policies: runs.to_vec(),
        }
    }

    #[test]
    fn without_a_handoff_only_the_own_run_counts() {
        assert_eq!(effective_source_policy(Some(N), None), N);
        assert_eq!(effective_source_policy(Some(T), None), T);
        assert_eq!(effective_source_policy(Some(U), None), U);
    }

    #[test]
    fn a_missing_own_run_is_no_training() {
        assert_eq!(effective_source_policy(None, None), N);
        assert_eq!(
            effective_source_policy(None, Some(&handoff(0, false, &[]))),
            N
        );
        assert_eq!(
            effective_source_policy(None, Some(&handoff(2, true, &[Some(U)]))),
            N
        );
    }

    #[test]
    fn a_handoff_with_zero_turns_is_treated_as_no_handoff() {
        // 先頭の turn の前で Rewind: turns_total == 0 で origins も source_runs も空。
        assert_eq!(
            effective_source_policy(Some(T), Some(&handoff(0, false, &[]))),
            T
        );
        assert_eq!(
            effective_source_policy(Some(U), Some(&handoff(0, false, &[]))),
            U
        );
    }

    #[test]
    fn the_minimum_of_own_and_every_source_run_wins() {
        assert_eq!(
            effective_source_policy(Some(U), Some(&handoff(3, true, &[Some(T), Some(U)]))),
            T
        );
        assert_eq!(
            effective_source_policy(Some(T), Some(&handoff(3, true, &[Some(U), Some(U)]))),
            T,
            "own より緩い引き継ぎは効かない"
        );
        assert_eq!(
            effective_source_policy(Some(U), Some(&handoff(3, true, &[Some(U), Some(N)]))),
            N
        );
        assert_eq!(
            effective_source_policy(Some(U), Some(&handoff(1, true, &[Some(U)]))),
            U
        );
    }

    #[test]
    fn a_source_run_without_a_run_is_unknown_so_no_training() {
        assert_eq!(
            effective_source_policy(Some(U), Some(&handoff(2, true, &[Some(U), None]))),
            N
        );
        assert_eq!(
            effective_source_policy(Some(T), Some(&handoff(1, true, &[None]))),
            N
        );
    }

    #[test]
    fn a_legacy_record_with_origins_but_no_source_runs_is_no_training() {
        assert_eq!(
            effective_source_policy(Some(U), Some(&handoff(2, true, &[]))),
            N
        );
        // origins が空でも turn があるのに source_runs が空なら、安全側に倒す。
        assert_eq!(
            effective_source_policy(Some(U), Some(&handoff(2, false, &[]))),
            N
        );
    }
}
