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
    assert_eq!(names, ["kotoyose-config-bundle"]); // Task 2・5 で増やす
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
