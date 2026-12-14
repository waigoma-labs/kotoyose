use kotoyose_domain::*;

const BASE: &str = "version: 2\nconnections:\n  or:\n    driver: openai\n    provider: openrouter\n    auth:\n      kind: api_key\n      base_url: https://openrouter.ai/api/v1\n";

fn parse(extra: &str) -> Result<ConfigV2, DomainError> {
    ConfigV2::from_yaml_str(&format!("{BASE}{extra}"))
}

const KEYS: &str =
    "      keys:\n        - {name: main, secret: or-main}\n        - {name: ci, env: OR_CI}\n";

#[test]
fn keys_parse_and_round_trip() {
    let c = parse(KEYS).unwrap();
    let entries = c.connections["or"].auth.key_entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].name, "main");
    assert_eq!(entries[1].env.as_deref(), Some("OR_CI"));
    let again = ConfigV2::from_yaml_str(&c.to_yaml_string().unwrap()).unwrap();
    assert!(again == c);
}

#[test]
fn single_key_connection_is_one_default_key_and_round_trips_unchanged() {
    let c = parse("      secret: or-key\n").unwrap();
    let entries = c.connections["or"].auth.key_entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "default");
    assert_eq!(entries[0].secret.as_deref(), Some("or-key"));
    let yaml = c.to_yaml_string().unwrap();
    assert!(!yaml.contains("keys"), "{yaml}");
    assert!(!yaml.contains("env:\n  "), "{yaml}");
    assert!(ConfigV2::from_yaml_str(&yaml).unwrap() == c);
}

#[test]
fn invalid_key_lists_fail() {
    for extra in [
        "      secret: s\n      keys:\n        - {name: a, secret: x}\n",
        "      env: E\n      keys:\n        - {name: a, secret: x}\n",
        "      keys: []\n",
        "      keys:\n        - {name: a, secret: x}\n        - {name: a, secret: y}\n",
        "      keys:\n        - {name: 'a/b', secret: x}\n",
        "      keys:\n        - {name: 'a#b', secret: x}\n",
        "      keys:\n        - {name: 'a|b', secret: x}\n",
        "      keys:\n        - {name: '', secret: x}\n",
        "      keys:\n        - {name: a}\n",
        "      keys:\n        - {name: a, secret: x, env: Y}\n",
        "      keys:\n        - {name: a, secret: x, other: 1}\n",
        "      keys:\n        - {name: a, secret: 'a/b'}\n",
        "      keys:\n        - {name: a, env: '  '}\n",
    ] {
        assert!(parse(extra).is_err(), "{extra}");
    }
}

#[test]
fn connection_env_rules() {
    let claude = |env: &str, driver: &str| {
        ConfigV2::from_yaml_str(&format!(
            "version: 2\nconnections:\n  k:\n    driver: {driver}\n    provider: kimi\n    auth: {{kind: api_key, base_url: 'https://api.moonshot.ai/anthropic', secret: s}}\n    env: {env}\n"
        ))
    };
    let c = claude("{ANTHROPIC_DEFAULT_OPUS_MODEL: 'kimi-k3[1m]'}", "claude").unwrap();
    assert_eq!(c.connections["k"].env.len(), 1);
    assert!(ConfigV2::from_yaml_str(&c.to_yaml_string().unwrap()).unwrap() == c);
    assert!(claude("{NODE_OPTIONS: x}", "claude").is_err());
    assert!(claude("{ANTHROPIC_DEFAULT_OPUS_MODEL: x}", "openai").is_err());
    let long = "x".repeat(4097);
    assert!(claude(&format!("{{API_TIMEOUT_MS: '{long}'}}"), "claude").is_err());
    assert!(claude("{API_TIMEOUT_MS: \"a\\0b\"}", "claude").is_err());
    // サブスクリプション接続では書けない。
    assert!(
        ConfigV2::from_yaml_str(
            "version: 2\nconnections:\n  k:\n    driver: claude\n    auth: {kind: subscription}\n    env: {API_TIMEOUT_MS: '1'}\n"
        )
        .is_err()
    );
}

#[test]
fn combo_candidate_connection_and_key() {
    let pool = |cand: &str| format!("{KEYS}pools:\n  free:\n    candidates:\n      - {cand}\n");
    assert!(parse(&pool("{model: openrouter/m, connection: or, key: main}")).is_ok());
    assert!(parse(&pool("{model: openrouter/m, connection: or}")).is_ok());
    assert!(parse(&pool("{model: openrouter/m, key: main}")).is_err());
    assert!(parse(&pool("{model: openrouter/m, connection: or, key: nope}")).is_err());
    assert!(parse(&pool("{model: openrouter/m, connection: absent}")).is_err());
    let single = "      secret: s\npools:\n  free:\n    candidates:\n      - {model: openrouter/m, connection: or, key: default}\n";
    assert!(parse(single).is_err());
}

#[test]
fn key_errors_do_not_echo_values() {
    let error = parse("      keys:\n        - {name: a, secret: hidden-secret, env: hidden-env}\n")
        .err()
        .unwrap()
        .to_string();
    assert!(!error.contains("hidden"));
}
