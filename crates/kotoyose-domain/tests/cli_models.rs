//! subscription CLI の一覧と同梱カタログの合流・未対応の印付け。
use kotoyose_domain::{
    AvailableModel, CliListing, CliModel, ConfigV2, ModelSource, SeenModel, available_models,
    cli_models::{parse_codex_models, parse_cursor_list, parse_tab_list},
};
use std::collections::BTreeMap;

const CONNECTIONS: &str = "
version: 2
connections:
  cursor-cli: {driver: acp, provider: cursor, on: local, auth: {kind: subscription}}
  codex-cli: {driver: codex, provider: codex, on: local, auth: {kind: subscription}}
  agy: {driver: acp, provider: agy, on: local, auth: {kind: subscription}}
  claude-cli: {driver: claude, provider: claude, on: local, auth: {kind: subscription}}
aliases:
  fast: {connection: codex-cli, model: gpt-6-luna}
";

const CURSOR: &str = "Available models\n\ncomposer-2.5 - Composer 2.5 (default)\ngrok-4.7-low - Grok 4.7 Low\ngrok-4.7-high-fast - Grok 4.7 High Fast\u{200B}\ncursor-grok-4.6-medium - Grok 4.6 Medium\n";

fn config() -> ConfigV2 {
    ConfigV2::from_yaml_str(CONNECTIONS).expect("config")
}

fn listing(models: Vec<CliModel>, at: &str) -> CliListing {
    CliListing {
        seen: models
            .iter()
            .map(|m| SeenModel {
                id: m.id.clone(),
                label: m.label.clone(),
                last_seen: at.into(),
            })
            .collect(),
        current: models,
        fetched_at: Some(at.into()),
        error: None,
    }
}

fn find<'a>(models: &'a [AvailableModel], model_ref: &str) -> Option<&'a AvailableModel> {
    models.iter().find(|model| model.model_ref == model_ref)
}

fn list(config: &ConfigV2) -> Vec<AvailableModel> {
    available_models(config, &BTreeMap::new())
}

#[test]
fn nothing_is_marked_before_a_list_exists() {
    let models = list(&config());
    assert!(models.iter().all(|m| m.supported && m.last_seen.is_none()));
}

#[test]
fn cli_ids_outside_the_bundle_appear_and_effort_variants_fold_into_the_bundled_entry() {
    let mut config = config();
    config
        .cli_models
        .insert("cursor".into(), listing(parse_cursor_list(CURSOR), "t1"));
    let models = list(&config);
    // 同梱 `grok-4.7` は `-low` / `-high-fast` で提供されているとみなし、接尾辞付きは並べない。
    assert!(find(&models, "cursor/grok-4.7").unwrap().supported);
    assert!(find(&models, "cursor/grok-4.7-low").is_none());
    assert!(find(&models, "cursor/grok-4.7-high-fast").is_none());
    // 同梱に無い ID は CLI 由来で現れ、ラベルは CLI のもの。
    let extra = find(&models, "cursor/cursor-grok-4.6-medium").unwrap();
    assert!(extra.supported);
    assert_eq!(extra.sources, [ModelSource::Cli]);
    assert_eq!(extra.label, "Grok 4.6 Medium");
    assert_eq!(extra.last_seen.as_deref(), Some("t1"));
    // 完全一致した同梱の項目は出どころに Bundled を保つ。
    assert!(
        find(&models, "cursor/composer-2.5")
            .unwrap()
            .sources
            .contains(&ModelSource::Bundled)
    );
}

#[test]
fn bundled_models_missing_from_a_successful_list_are_not_supported() {
    let mut config = config();
    config.cli_models.insert(
        "codex".into(),
        listing(
            parse_codex_models(&serde_json::json!({"data":[
                {"id":"gpt-6.3-astra","displayName":"GPT-6.3-Astra"},
                {"id":"gpt-6.2-sol","displayName":"GPT-6.2-Sol"}
            ]})),
            "t1",
        ),
    );
    let models = list(&config);
    assert!(find(&models, "codex/gpt-6.3-astra").unwrap().supported);
    assert!(find(&models, "codex/gpt-6.2-sol").unwrap().supported);
    let gone = find(&models, "codex/gpt-6-luna").expect("still listed");
    assert!(!gone.supported);
    // 他の provider は影響を受けない。
    assert!(find(&models, "claude/claude-opus-5-5").unwrap().supported);
}

#[test]
fn grok_lists_add_models_but_never_mark_missing_ones() {
    let mut config = ConfigV2::from_yaml_str(
        "version: 2\nconnections:\n  grok-cli: {driver: acp, provider: grok, on: local, auth: {kind: subscription}}\n",
    )
    .unwrap();
    config.cli_models.insert(
        "grok".into(),
        listing(parse_tab_list("grok-5\tGrok 5\n"), "t1"),
    );
    let models = list(&config);
    assert!(find(&models, "grok/grok-5").is_some());
    // 同梱の grok-4.7 は一覧に無いが、grok の形式は未検証なので未対応にしない。
    assert!(find(&models, "grok/grok-4.7").unwrap().supported);
}

#[test]
fn the_fixed_cursor_entry_is_never_marked_missing() {
    let mut config = config();
    config
        .cli_models
        .insert("cursor".into(), listing(parse_cursor_list(CURSOR), "t1"));
    assert!(find(&list(&config), "cursor/auto").unwrap().supported);
}

#[test]
fn a_failed_or_never_run_fetch_marks_nothing_but_keeps_the_last_good_list() {
    let mut config = config();
    let mut failed = listing(
        vec![CliModel {
            id: "gpt-6.3-astra".into(),
            label: None,
        }],
        "t1",
    );
    failed.error = Some("CLI timed out".into());
    config.cli_models.insert("codex".into(), failed);
    let models = list(&config);
    assert!(models.iter().all(|m| m.supported));
    // 直近が失敗でも、過去に取れた分は候補に出す。
    assert!(find(&models, "codex/gpt-6.3-astra").is_some());
    // 一度も成功していない失敗は何も足さない。
    config.cli_models.insert(
        "codex".into(),
        CliListing {
            error: Some("CLI could not be started".into()),
            ..Default::default()
        },
    );
    assert!(list(&config).iter().all(|m| m.supported));
}

#[test]
fn a_previously_listed_model_that_disappears_is_kept_as_unsupported_with_its_last_seen_time() {
    let mut config = config();
    let mut entry = listing(
        parse_tab_list("Fetching available models...\ngemini-4-neon-high\tGemini 4 Neon (High)\n"),
        "t2",
    );
    entry.seen.push(SeenModel {
        id: "gemini-3-old".into(),
        label: Some("Gemini 3 Old".into()),
        last_seen: "t1".into(),
    });
    config.cli_models.insert("antigravity".into(), entry);
    let models = list(&config);
    let old = find(&models, "antigravity/gemini-3-old").unwrap();
    assert!(!old.supported);
    assert_eq!(old.last_seen.as_deref(), Some("t1"));
    assert!(
        find(&models, "antigravity/gemini-4-neon-high")
            .unwrap()
            .supported
    );
    // 同梱の `gemini-4-hydrogen-high` は一覧に無いので未対応。
    assert!(
        !find(&models, "antigravity/gemini-4-hydrogen-high")
            .unwrap()
            .supported
    );
}

#[test]
fn user_overrides_stay_listed_but_flagged_and_api_models_are_not_marked() {
    let mut config = ConfigV2::from_yaml_str(&format!(
        "{CONNECTIONS}models:\n  codex/my-custom: {{label: Mine}}\n"
    ))
    .unwrap();
    config.cli_models.insert(
        "codex".into(),
        listing(
            parse_codex_models(&serde_json::json!({"data":[{"id":"gpt-6.3-astra"}]})),
            "t1",
        ),
    );
    let models = list(&config);
    let custom = find(&models, "codex/my-custom").unwrap();
    // 選択肢には残り (supported のまま)、一覧に無いことだけが印として付く。
    assert!(custom.supported);
    assert!(custom.not_offered);
    assert!(custom.sources.contains(&ModelSource::Config));
    // API が報告したモデルは CLI の一覧に無くても未対応にしない。
    let api = BTreeMap::from([("codex".to_owned(), vec!["gpt-api-only".to_owned()])]);
    let models = available_models(&config, &api);
    assert!(find(&models, "codex/gpt-api-only").unwrap().supported);
}

#[test]
fn merging_without_cli_listings_matches_the_api_merge_of_before() {
    let api = BTreeMap::from([("claude".to_owned(), vec!["claude-custom-1".to_owned()])]);
    let models = available_models(&config(), &api);
    let custom = find(&models, "claude/claude-custom-1").unwrap();
    assert_eq!(custom.sources, [ModelSource::Api]);
    assert!(custom.supported);
}

#[test]
fn aliases_that_reference_an_unsupported_model_still_load_and_validate() {
    let mut config = config();
    config.cli_models.insert(
        "codex".into(),
        listing(
            parse_codex_models(&serde_json::json!({"data":[{"id":"gpt-6.3-astra"}]})),
            "t1",
        ),
    );
    // alias は gpt-6-luna を指したまま。一覧では未対応でも検証は通る。
    assert!(!find(&list(&config), "codex/gpt-6-luna").unwrap().supported);
    assert!(config.validate().is_ok());
    assert!(config.aliases.contains_key("fast"));
}

const AGY: &str = "Fetching available models...\ngemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\ngemini-4-hydrogen-xhigh\tGemini 4 Hydrogen (XHigh)\ngemini-4-hydrogen-low\tGemini 4 Hydrogen (Low)\ngemini-4-neon-high\tGemini 4 Neon (High)\ngemini-4-neon-low\tGemini 4 Neon (Low)\nclaude-opus-5-5-low\tClaude Opus 5.5 (Low)\nclaude-opus-5-5-high\tClaude Opus 5.5 (High)\ngemini-pro-orchestrator\tOrchestrator (Carbon)\n";

#[test]
fn effort_suffixed_antigravity_ids_collapse_into_one_base_row_with_the_found_efforts() {
    let mut config = config();
    config
        .cli_models
        .insert("antigravity".into(), listing(parse_tab_list(AGY), "t1"));
    let models = list(&config);
    let opus = find(&models, "antigravity/claude-opus-5-5").expect("synthesized base");
    assert_eq!(opus.efforts, ["low", "high"]);
    assert_eq!(opus.label, "Claude Opus 5.5");
    assert_eq!(opus.sources, [ModelSource::Cli]);
    assert!(opus.supported);
    assert_eq!(
        find(&models, "antigravity/gemini-4-neon").unwrap().efforts,
        ["low", "high"]
    );
    // 接尾辞付きの ID は行にも選択肢にも出ない。
    for hidden in [
        "claude-opus-5-5-low",
        "claude-opus-5-5-high",
        "gemini-4-neon-high",
        "gemini-4-neon-low",
    ] {
        assert!(
            find(&models, &format!("antigravity/{hidden}")).is_none(),
            "{hidden}"
        );
    }
    // 同梱の `gemini-4-hydrogen-high` 自身が接尾辞付きなので、base の行に畳む (実行では使える)。
    let hydrogen = find(&models, "antigravity/gemini-4-hydrogen").unwrap();
    assert_eq!(hydrogen.efforts, ["low", "high", "xhigh"]);
    assert!(find(&models, "antigravity/gemini-4-hydrogen-high").is_none());
    // effort の無い ID はそのまま。
    assert!(find(&models, "antigravity/gemini-pro-orchestrator").is_some());
}

#[test]
fn a_bundled_base_takes_its_efforts_from_the_cli_list() {
    let mut config = config();
    config
        .cli_models
        .insert("cursor".into(), listing(parse_cursor_list(CURSOR), "t1"));
    let grok = find(&list(&config), "cursor/grok-4.7").unwrap().clone();
    // `-low` と `-high-fast` が見つかった。`-fast` は effort に数えない。
    assert_eq!(grok.efforts, ["low", "high"]);
}
