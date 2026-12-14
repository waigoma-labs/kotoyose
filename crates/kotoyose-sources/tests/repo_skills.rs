//! リポジトリ同梱の skills 束と marketplace 定義の整合を確かめる。

use std::path::{Path, PathBuf};

use kotoyose_sources::{
    bundle::{LayoutHint, interpret},
    local::read_local_tree,
    marketplace::{Catalog, PluginSource, parse_catalog},
    policy::Limits,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf()
}

fn read_json(path: &Path) -> serde_json::Value {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn catalog() -> Catalog {
    let bytes = std::fs::read(repo_root().join(".claude-plugin/marketplace.json")).unwrap();
    parse_catalog(&bytes).unwrap()
}

/// `skills/` と `.claude-plugin/` の下の `.md` と `.json` (README・各束の本文と定義・marketplace)。
fn public_hygiene_files() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("md" | "json")
            ) {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(&repo_root().join("skills"), &mut files);
    walk(&repo_root().join(".claude-plugin"), &mut files);
    files.sort();
    files
}

fn relative_path(plugin: &kotoyose_sources::marketplace::CatalogPlugin) -> &str {
    let PluginSource::Relative(path) = &plugin.source else {
        panic!("{} must be a relative source", plugin.name)
    };
    path
}

#[test]
fn marketplace_lists_every_public_bundle_with_matching_versions() {
    let catalog = catalog();
    assert_eq!(catalog.name, "kotoyose");
    let names: Vec<_> = catalog.plugins.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "kotoyose-config-bundle",
            "kotoyose-delegation-bundle",
            "kotoyose-skills-bundle"
        ]
    );
    for plugin in &catalog.plugins {
        let path = relative_path(plugin);
        let manifest = read_json(&repo_root().join(path).join(".claude-plugin/plugin.json"));
        assert_eq!(manifest["name"], plugin.name.as_str());
        assert_eq!(manifest["version"].as_str(), plugin.version.as_deref());
        for key in [
            "description",
            "author",
            "homepage",
            "repository",
            "license",
            "keywords",
        ] {
            assert!(
                !manifest[key].is_null(),
                "{}: plugin.json lacks {key}",
                plugin.name
            );
        }
    }
}

#[test]
fn every_listed_bundle_yields_skills_with_name_and_description() {
    for plugin in &catalog().plugins {
        let dir = repo_root().join(relative_path(plugin));
        let (tree, skipped) = read_local_tree(&dir, &Limits::DEFAULT).unwrap();
        let bundle = interpret(
            tree,
            skipped,
            LayoutHint::Plugin,
            &plugin.name,
            &Limits::DEFAULT,
        )
        .unwrap_or_else(|e| panic!("{}: {e}", plugin.name));
        assert!(!bundle.skills.is_empty(), "{}: no skills", plugin.name);
        for skill in &bundle.skills {
            assert!(!skill.name.is_empty(), "{}: unnamed skill", plugin.name);
            assert!(
                skill.description.as_deref().is_some_and(|d| !d.is_empty()),
                "{}: {} lacks a description",
                plugin.name,
                skill.name
            );
        }
        assert!(
            bundle.skipped.is_empty(),
            "{}: skipped {:?}",
            plugin.name,
            bundle.skipped
        );
        assert!(
            bundle.ignored.is_empty(),
            "{}: ignored {:?}",
            plugin.name,
            bundle.ignored
        );
    }
}

#[test]
fn public_skills_carry_no_private_details() {
    // 公開前の漏れ検査がこのファイル自身を拾わないよう、パスの型は分けて組み立てる。
    let homes = ["/ho", "me/|/Us", "ers/|C:\\\\Us", "ers"].concat();
    let banned = regex::Regex::new(&format!(
        r"{homes}|192\.168\.|\b10\.\d+\.\d+\.\d+|taskhub|secretary|[\w-]\.(local|lan|ts\.net|internal)\b"
    ))
    .unwrap();
    let files = public_hygiene_files();
    assert!(!files.is_empty());
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            !banned.is_match(&text),
            "{} holds a private detail",
            file.display()
        );
    }
}

/// 利用者が付ける名前をキーに持つ最上位のセクション。直下のキーは名前なので数えない。
const NAMED_SECTIONS: &[&str] = &[
    "connections",
    "aliases",
    "pools",
    "clients",
    "mcps",
    "prompts",
    "skills",
    "models",
    "toolsets",
    "places",
];

/// 中身が利用者の自由な文字列になるキー (どの深さでも)。中のキーは数えない。
const FREEFORM_KEYS: &[&str] = &["env", "headers"];

/// 最上位の自由形式のマップ。中のキーは数えない。
const FREEFORM_SECTIONS: &[&str] = &["settings"];

/// `value` の中の仕様上のキーを `out` に集める。`depth` は最上位を 0 とした深さ。
fn collect_schema_keys(
    value: &serde_yaml_ng::Value,
    depth: usize,
    top: Option<&str>,
    out: &mut std::collections::BTreeSet<String>,
) {
    match value {
        serde_yaml_ng::Value::Mapping(map) => {
            for (key, child) in map {
                let key = key.as_str().expect("config keys are strings");
                // セクション直下のキーは利用者が付けた名前なので、キーとしては数えない。
                let is_name = depth == 1 && top.is_some_and(|t| NAMED_SECTIONS.contains(&t));
                if !is_name {
                    out.insert(key.to_string());
                }
                let freeform = FREEFORM_KEYS.contains(&key)
                    || (depth == 0 && FREEFORM_SECTIONS.contains(&key));
                if !freeform {
                    let top = if depth == 0 { Some(key) } else { top };
                    collect_schema_keys(child, depth + 1, top, out);
                }
            }
        }
        serde_yaml_ng::Value::Sequence(items) => {
            for item in items {
                collect_schema_keys(item, depth, top, out);
            }
        }
        _ => {}
    }
}

#[test]
fn schema_reference_names_every_key_of_the_example_config() {
    let example = std::fs::read_to_string(repo_root().join("config.example.yml")).unwrap();
    let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(&example).unwrap();
    let mut keys = std::collections::BTreeSet::new();
    collect_schema_keys(&value, 0, None, &mut keys);
    assert!(keys.contains("driver") && keys.contains("candidates"));
    let schema = std::fs::read_to_string(
        repo_root()
            .join("skills/kotoyose-config-bundle/skills/kotoyose-config/references/schema.md"),
    )
    .unwrap();
    // 本文中の言及では足りない。表の行 (`|` で始まる行) に `key` の形で載っていること。
    let rows: Vec<&str> = schema
        .lines()
        .filter(|line| line.trim_start().starts_with('|'))
        .collect();
    let missing: Vec<_> = keys
        .iter()
        .filter(|key| {
            let needle = format!("`{key}`");
            !rows.iter().any(|row| row.contains(&needle))
        })
        .collect();
    assert!(
        missing.is_empty(),
        "schema.md has no table row naming these keys of config.example.yml: {missing:?}"
    );
}
