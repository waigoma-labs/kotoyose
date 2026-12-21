//! `child:<slug>` の MCP 参照。Child の場所でだけ使え、Host の場所では検証と展開が断る。
use kotoyose_domain::{ConfigV2, resolve::*};

const BASE: &str = "
version: 2
connections:
  claude-local: {driver: claude, provider: claude, on: local, auth: {kind: subscription}}
  claude-win: {driver: claude, provider: claude, on: \"child:win\", auth: {kind: subscription}}
models:
  claude/claude-opus-5-5: {effort: high}
places:
  host: {on: host, cwd: /work, roots: [/work]}
  win: {on: \"child:win\", cwd: /w, roots: [/w]}
pools:
  fast: {candidates: [{model: claude/claude-opus-5-5}]}
mcps:
  docs: {type: http, url: \"https://docs.example.com/mcp\"}
toolsets:
  child-tools: {mcps: [\"child:docs\", docs]}
";

fn parse(extra: &str) -> Result<ConfigV2, String> {
    ConfigV2::from_yaml_str(&format!("{BASE}{extra}")).map_err(|error| error.to_string())
}

#[test]
fn a_toolset_may_hold_child_references_without_any_alias() {
    parse("").unwrap();
}

#[test]
fn a_compose_alias_on_a_child_place_keeps_child_references() {
    let config =
        parse("aliases:\n  a: {compose: {model: claude/claude-opus-5-5, toolset: child-tools, place: win}}\n")
            .unwrap();
    assert_eq!(config.aliases["a"].mcps, ["child:docs", "docs"]);
}

#[test]
fn a_compose_alias_on_a_host_place_is_rejected() {
    let error =
        parse("aliases:\n  a: {compose: {model: claude/claude-opus-5-5, toolset: child-tools, place: host}}\n")
            .unwrap_err();
    assert!(
        error.contains(
            "toolset 'child-tools' uses child MCP 'child:docs', which requires a child place"
        ),
        "{error}"
    );
}

#[test]
fn a_combo_compose_alias_follows_its_place() {
    let on_host =
        parse("aliases:\n  a: {compose: {model: fast, toolset: child-tools, place: host}}\n")
            .unwrap_err();
    assert!(
        on_host.contains("alias 'a' uses child MCP 'child:docs', which requires a child place"),
        "{on_host}"
    );
    parse("aliases:\n  a: {compose: {model: fast, toolset: child-tools, place: win}}\n").unwrap();
}

#[test]
fn a_flat_alias_follows_its_place() {
    let host = "aliases:\n  a: {connection: claude-local, model: claude-opus-5-5, place: local, mcps: [\"child:docs\"]}\n";
    let error = parse(host).unwrap_err();
    assert!(
        error.contains("alias 'a' uses child MCP 'child:docs', which requires a child place"),
        "{error}"
    );
    let child = "aliases:\n  a: {connection: claude-win, model: claude-opus-5-5, place: \"child:win\", mcps: [\"child:docs\", docs]}\n";
    parse(child).unwrap();
    // `child:` を使わない従来の参照は、Host の場所でも今までどおり通る。
    let plain = "aliases:\n  a: {connection: claude-local, model: claude-opus-5-5, place: local, mcps: [docs]}\n";
    parse(plain).unwrap();
}

#[test]
fn the_part_after_child_must_be_a_slug() {
    for reference in ["child:", "child:a b", "child:../x", "child:a/b", "child:.."] {
        let yaml = BASE.replace(
            "child-tools: {mcps: [\"child:docs\", docs]}",
            &format!("child-tools: {{mcps: [\"{reference}\"]}}"),
        );
        let error = ConfigV2::from_yaml_str(&yaml).unwrap_err().to_string();
        assert!(
            error.contains("child MCP reference must be child:<slug>"),
            "{reference}: {error}"
        );
    }
}

#[test]
fn unknown_plain_names_are_still_rejected() {
    let yaml = BASE.replace("[\"child:docs\", docs]", "[nope]");
    let error = ConfigV2::from_yaml_str(&yaml).unwrap_err().to_string();
    assert!(error.contains("unknown MCP reference"), "{error}");
}

#[test]
fn combination_alias_refuses_child_references_on_a_host_place() {
    let config = parse("").unwrap();
    let combination = |place| Combination {
        model: "claude/claude-opus-5-5",
        effort: None,
        toolset: Some("child-tools"),
        place,
        approval: None,
        connection: None,
    };
    let error = combination_alias(&config, &combination("host"))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(
            "toolset 'child-tools' uses child MCP 'child:docs', which requires a child place"
        ),
        "{error}"
    );
    assert_eq!(
        combination_alias(&config, &combination("win"))
            .unwrap()
            .mcps,
        ["child:docs", "docs"]
    );
}
