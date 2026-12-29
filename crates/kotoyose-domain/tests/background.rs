//! 非同期委譲の設定を読み込み、解決し、検証する。

use kotoyose_domain::{ConfigV2, DomainError, Toolset};

const BASE: &str = "
version: 2
connections:
  cli: {driver: codex, auth: {kind: subscription}}
models:
  codex/example: {cost: low}
places:
  local: {on: host}
toolsets:
  lead: {background: {auto_wake: 5}}
aliases:
  parent: {compose: {model: codex/example, toolset: lead, place: local}}
  flat: {connection: cli, model: example}
";

#[test]
fn background_inherits_wakes_and_the_run_limit() {
    let toolset: Toolset = serde_yaml_ng::from_str("background: {}").unwrap();
    let b = toolset.background.unwrap();
    assert_eq!((b.auto_wake, b.timeout_minutes), (None, None));
}

#[test]
fn compose_alias_inherits_background_from_its_toolset() {
    let config = ConfigV2::from_yaml_str(BASE).unwrap();
    let background = config.aliases["parent"].background.as_ref().unwrap();
    assert_eq!(
        (background.auto_wake, background.timeout_minutes),
        (Some(5), None)
    );

    let flat = serde_yaml_ng::to_value(&config.aliases["flat"]).unwrap();
    assert!(flat.get("background").is_none());
    let toolset = serde_yaml_ng::to_value(Toolset::default()).unwrap();
    assert!(toolset.get("background").is_none());
    assert_eq!(
        ConfigV2::from_yaml_str(&config.to_yaml_string().unwrap()).unwrap(),
        config
    );
}

#[test]
fn validation_rejects_out_of_range_background() {
    let flat = BASE
        .replace("lead: {background: {auto_wake: 5}}", "lead: {}")
        .replace(
            "model: example}",
            "model: example, background: {auto_wake: 5}}",
        );
    for base in [BASE, flat.as_str()] {
        for (settings, field) in [
            ("auto_wake: 201", "auto_wake"),
            ("timeout_minutes: 0", "timeout_minutes"),
            ("timeout_minutes: 1441", "timeout_minutes"),
        ] {
            let source = base.replace("auto_wake: 5", settings);
            assert!(matches!(
                ConfigV2::from_yaml_str(&source),
                Err(DomainError::Validation(message))
                    if message.starts_with(&format!("background.{field}:"))
            ));
        }
        for settings in [
            "auto_wake: 0, timeout_minutes: 1440",
            "auto_wake: 200, timeout_minutes: 1",
        ] {
            ConfigV2::from_yaml_str(&base.replace("auto_wake: 5", settings)).unwrap();
        }
    }
}

fn config_with(settings: &str, alias_wake: &str, toolset_background: &str) -> ConfigV2 {
    ConfigV2::from_yaml_str(&format!(
        "
version: 2
settings:
{settings}
connections:
  cli: {{driver: codex, auth: {{kind: subscription}}}}
models:
  codex/example: {{cost: low}}
places:
  local: {{on: host}}
toolsets:
  lead: {{{toolset_background}}}
aliases:
  flat: {{connection: cli, model: example{alias_wake}}}
"
    ))
    .unwrap()
}

#[test]
fn auto_wake_resolves_field_by_field_toolset_alias_global_then_30() {
    let resolve = |config: &ConfigV2, toolset: bool, alias: bool| {
        config.effective_auto_wake(
            toolset.then(|| &config.toolsets["lead"]),
            alias.then(|| &config.aliases["flat"]),
        )
    };
    let all = config_with(
        "  auto_wake_default: 50",
        ", background: {auto_wake: 20}",
        "background: {auto_wake: 10}",
    );
    assert_eq!(resolve(&all, true, true), 10);
    assert_eq!(resolve(&all, false, true), 20);
    assert_eq!(resolve(&all, false, false), 50);

    // toolset が timeout_minutes だけを書いても alias の auto_wake は消えない。
    let partial = config_with(
        "  auto_wake_default: 50",
        ", background: {auto_wake: 20}",
        "background: {timeout_minutes: 90}",
    );
    assert_eq!(resolve(&partial, true, true), 20);
    let inherit = config_with(
        "  auto_wake_default: 50",
        "",
        "background: {timeout_minutes: 90}",
    );
    assert_eq!(resolve(&inherit, true, true), 50);

    let none = config_with("  turn_timeout_seconds: 60", "", "");
    assert_eq!(resolve(&none, true, true), 30);
    assert_eq!(resolve(&none, false, false), 30);
}

#[test]
fn child_timeout_resolves_field_by_field_toolset_then_alias() {
    let resolve = |alias: &str, toolset: &str| {
        let config = config_with("  turn_timeout_seconds: 7200", alias, toolset);
        config.child_timeout_minutes(
            Some(&config.toolsets["lead"]),
            Some(&config.aliases["flat"]),
        )
    };
    let alias = ", background: {timeout_minutes: 20}";
    assert_eq!(
        resolve(alias, "background: {timeout_minutes: 10}"),
        Some(10)
    );
    // toolset が auto_wake だけを書いても alias の timeout_minutes は消えない。
    assert_eq!(resolve(alias, "background: {auto_wake: 5}"), Some(20));
    assert_eq!(resolve("", "background: {auto_wake: 5}"), None);
}

#[test]
fn zero_is_a_valid_limit_at_every_layer() {
    let global = config_with("  auto_wake_default: 0", "", "");
    assert_eq!(global.auto_wake_default().unwrap(), Some(0));
    assert_eq!(global.effective_auto_wake(None, None), 0);
    let alias = config_with(
        "  auto_wake_default: 50",
        ", background: {auto_wake: 0}",
        "",
    );
    assert_eq!(
        alias.effective_auto_wake(None, Some(&alias.aliases["flat"])),
        0
    );
    // toolset の 0 は alias と全体の値より優先する。
    let toolset = config_with(
        "  auto_wake_default: 50",
        ", background: {auto_wake: 9}",
        "background: {auto_wake: 0}",
    );
    assert_eq!(
        toolset.effective_auto_wake(
            Some(&toolset.toolsets["lead"]),
            Some(&toolset.aliases["flat"])
        ),
        0
    );
}

#[test]
fn auto_wake_default_is_validated_and_round_trips() {
    for good in ["0", "30", "200"] {
        config_with(&format!("  auto_wake_default: {good}"), "", "");
    }
    for bad in ["201", "-1", "1.5", "\"30\"", "true"] {
        let source = format!("version: 2\nsettings:\n  auto_wake_default: {bad}\n");
        assert!(
            matches!(
                ConfigV2::from_yaml_str(&source),
                Err(DomainError::Validation(message)) if message.contains("auto_wake_default")
            ),
            "{bad}"
        );
    }
    let mut config = ConfigV2::default();
    assert!(config.set_auto_wake_default(Some(201)).is_err());
    assert_eq!(config.auto_wake_default().unwrap(), None);
    config.set_auto_wake_default(Some(7)).unwrap();
    assert_eq!(config.auto_wake_default().unwrap(), Some(7));
    let reloaded = ConfigV2::from_yaml_str(&config.to_yaml_string().unwrap()).unwrap();
    assert_eq!(reloaded.auto_wake_default().unwrap(), Some(7));
    config.set_auto_wake_default(None).unwrap();
    assert_eq!(config.auto_wake_default().unwrap(), None);
}

#[test]
fn explicit_30_in_a_toolset_survives_a_round_trip_and_beats_the_global_default() {
    let config = config_with("  auto_wake_default: 50", "", "background: {auto_wake: 30}");
    assert_eq!(
        config.effective_auto_wake(Some(&config.toolsets["lead"]), None),
        30
    );
    let reloaded = ConfigV2::from_yaml_str(&config.to_yaml_string().unwrap()).unwrap();
    assert_eq!(reloaded, config);
}
