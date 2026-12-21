//! `child_auto` の判定。実運用に近い設定 (接続 `claude-child-win` など、adapter は実機の名前) で確かめる。
use super::*;
use kotoyose_domain::DataPolicy;

/// Host の接続と、別の Child (wsl) の接続だけがある実運用に近い設定。
const BASE: &str = "version: 2
connections:
  claude-local: {driver: claude, auth: {kind: subscription}, data_policy: no_training}
  codex-local: {driver: codex, auth: {kind: subscription}, data_policy: no_training}
  claude-child-wsl: {driver: claude, provider: claude, on: 'child:wsl', auth: {kind: subscription}}
  codex-child-wsl: {driver: codex, provider: codex, on: 'child:wsl', auth: {kind: subscription}}
";

/// 実機の hello の adapters。
const REAL_ADAPTERS: [&str; 5] = [
    "claude.agent-sdk",
    "codex.app-server",
    "agy-cli",
    "cursor-cli",
    "grok-build",
];

fn config(extra: &str) -> ConfigV2 {
    ConfigV2::from_yaml_str(&format!("{BASE}{extra}")).unwrap_or_else(|error| panic!("{error}"))
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn run(config: &ConfigV2, adapters: &[&str], roots: &[&str], record: &AutoRecord) -> Plan {
    reconcile(
        config,
        "win",
        Adapters::Reported(&strings(adapters)),
        &strings(roots),
        record,
    )
}

/// 計画を適用した設定と記録 (呼び出し側が commit_config と保存でやること)。
fn applied(plan: &Plan) -> (ConfigV2, AutoRecord) {
    plan.config.validate().expect("planned config is valid");
    (plan.config.clone(), plan.record.clone())
}

/// 作らせた直後の設定と記録。
fn created(extra: &str, adapters: &[&str], roots: &[&str]) -> (ConfigV2, AutoRecord) {
    applied(&run(
        &config(extra),
        adapters,
        roots,
        &AutoRecord::default(),
    ))
}

fn kinds(plan: &Plan) -> Vec<NoteKind> {
    plan.notes.iter().map(|note| note.kind).collect()
}

fn win_connections(config: &ConfigV2) -> Vec<&str> {
    config
        .connections
        .iter()
        .filter(|(_, c)| c.on == Placement::Child("win".into()))
        .map(|(name, _)| name.as_str())
        .collect()
}

#[test]
fn claude_adapter_aliases_make_one_connection() {
    let plan = run(
        &config(""),
        &["claude", "claude.agent-sdk", "claude.agent"],
        &[],
        &AutoRecord::default(),
    );
    plan.config.validate().unwrap();
    assert_eq!(win_connections(&plan.config), ["claude-child-win"]);
    let connection = &plan.config.connections["claude-child-win"];
    assert_eq!(connection.driver, Driver::Claude);
    assert_eq!(connection.provider.as_deref(), Some("claude"));
    assert!(matches!(
        connection.auth,
        AuthConfig::Subscription {
            config_dir: None,
            home: None
        }
    ));
    assert_eq!(
        plan.record.connections.keys().collect::<Vec<_>>(),
        ["claude-child-win"]
    );
    assert!(plan.config_changed && plan.record_changed);
    assert_eq!(
        kinds(&plan),
        [NoteKind::Created, NoteKind::PlaceNoRoots],
        "{:?}",
        plan.notes
    );
}

#[test]
fn real_adapters_make_a_connection_per_provider() {
    let plan = run(&config(""), &REAL_ADAPTERS, &[], &AutoRecord::default());
    plan.config.validate().unwrap();
    assert_eq!(
        win_connections(&plan.config),
        [
            "agy-child-win",
            "claude-child-win",
            "codex-child-win",
            "cursor-child-win",
            "grok-child-win"
        ]
    );
    let agy = &plan.config.connections["agy-child-win"];
    assert_eq!(agy.driver, Driver::Acp);
    // 接続には宣言 id を書く (Child の ACP turn が `approved/{id}.json` を開く)。
    assert_eq!(agy.provider.as_deref(), Some("agy-cli"));
    assert_eq!(
        plan.config.connections["grok-child-win"].driver,
        Driver::Acp
    );
    assert_eq!(
        plan.config.connections["codex-child-win"].driver,
        Driver::Codex
    );
}

#[test]
fn unknown_adapters_are_reported_not_created() {
    let plan = run(
        &config(""),
        &["openai", "mystery"],
        &[],
        &AutoRecord::default(),
    );
    assert!(win_connections(&plan.config).is_empty());
    assert_eq!(
        plan.notes
            .iter()
            .filter(|n| n.kind == NoteKind::UnknownAdapter)
            .map(|n| n.subject.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["mystery", "openai"]
    );
}

#[test]
fn hand_made_connections_are_not_duplicated() {
    // `cursor` と `cursor-cli` は同じ provider。駆動も Child も同じなら重複しない。
    let existing = config(
        "  cursor-child-win: {driver: acp, provider: cursor-cli, on: 'child:win', auth: {kind: subscription}}
  agy-win: {driver: acp, provider: agy, on: 'child:win', auth: {kind: subscription}}
",
    );
    let plan = run(
        &existing,
        &["cursor", "agy-cli", "claude.agent-sdk"],
        &[],
        &AutoRecord::default(),
    );
    assert_eq!(
        win_connections(&plan.config),
        ["agy-win", "claude-child-win", "cursor-child-win"]
    );
    let exists: Vec<_> = plan
        .notes
        .iter()
        .filter(|n| n.kind == NoteKind::Exists)
        .map(|n| n.subject.as_deref().unwrap())
        .collect();
    assert_eq!(exists, ["agy-win", "cursor-child-win"]);
    // 別の Child (wsl) の接続は、win の分とはみなさない。
    assert!(plan.config.connections.contains_key("claude-child-win"));

    // 逆向き: 接続が `cursor`、adapter が `cursor-cli`。
    let plan = run(
        &config(
            "  cursor-hand: {driver: acp, provider: cursor, on: 'child:win', auth: {kind: subscription}}\n",
        ),
        &["cursor-cli"],
        &[],
        &AutoRecord::default(),
    );
    assert_eq!(win_connections(&plan.config), ["cursor-hand"]);
    assert!(!plan.config_changed && !plan.record_changed);
}

#[test]
fn names_get_a_numeric_suffix_when_taken() {
    let taken = config(
        "  claude-child-win: {driver: claude, auth: {kind: subscription}}
  claude-child-win-2: {driver: claude, auth: {kind: subscription}}
",
    );
    let plan = run(&taken, &["claude"], &[], &AutoRecord::default());
    plan.config.validate().unwrap();
    assert_eq!(win_connections(&plan.config), ["claude-child-win-3"]);
    assert_eq!(
        plan.record.connections.keys().collect::<Vec<_>>(),
        ["claude-child-win-3"]
    );
}

#[test]
fn copies_policy_from_the_preferred_host_subscription_connection() {
    // on: local が優先。isolated の方が名前順で先でも local を取る。
    let plan = run(
        &ConfigV2::from_yaml_str(
            "version: 2
connections:
  claude-a-isolated: {driver: claude, on: isolated, auth: {kind: subscription, config_dir: ~/c}, data_policy: training_allowed, show_quota: false}
  claude-z-local: {driver: claude, auth: {kind: subscription}, data_policy: unknown, show_quota: false}
",
        )
        .unwrap(),
        &["claude"],
        &[],
        &AutoRecord::default(),
    );
    let connection = &plan.config.connections["claude-child-win"];
    assert_eq!(connection.data_policy, DataPolicy::Unknown);
    assert!(!connection.show_quota);

    // local が無ければ名前順。API キー接続は写し元にしない。
    let plan = run(
        &ConfigV2::from_yaml_str(
            "version: 2
connections:
  codex-0-api: {driver: codex, auth: {kind: api_key, env: KEY}, data_policy: unknown}
  codex-b: {driver: codex, on: isolated, auth: {kind: subscription, home: ~/b}, data_policy: unknown, show_quota: false}
  codex-a: {driver: codex, on: isolated, auth: {kind: subscription, home: ~/a}, data_policy: training_allowed}
",
        )
        .unwrap(),
        &["codex.app-server"],
        &[],
        &AutoRecord::default(),
    );
    let connection = &plan.config.connections["codex-child-win"];
    assert_eq!(connection.data_policy, DataPolicy::TrainingAllowed);
    assert!(connection.show_quota);

    // 写し元が無ければ既定のまま。
    let plan = run(
        &ConfigV2::from_yaml_str("version: 2\n").unwrap(),
        &["grok-build"],
        &[],
        &AutoRecord::default(),
    );
    let connection = &plan.config.connections["grok-child-win"];
    assert_eq!(connection.data_policy, DataPolicy::NoTraining);
    assert!(connection.show_quota);
}

#[test]
fn pins_the_new_connection_into_explicit_model_connections() {
    let (next, record) = created(
        "models:
  claude/sonnet: {connections: [claude-local]}
  anthropic/haiku: {connections: [claude-local], label: Haiku}
  claude/opus: {label: Opus}
  codex/gpt-5: {connections: [codex-local]}
",
        &["claude"],
        &[],
    );
    assert_eq!(
        next.models["claude/sonnet"].connections,
        ["claude-local", "claude-child-win"]
    );
    assert_eq!(
        next.models["anthropic/haiku"].connections,
        ["claude-local", "claude-child-win"]
    );
    // 一覧を持たないモデルと、別 provider のモデルは変えない。
    assert!(next.models["claude/opus"].connections.is_empty());
    assert_eq!(next.models["codex/gpt-5"].connections, ["codex-local"]);

    // 外すときは一覧から抜き、空になって何も上書きしていないエントリは消す。
    let mut next = next;
    next.models.get_mut("claude/sonnet").unwrap().connections = vec!["claude-child-win".into()];
    next.models.get_mut("anthropic/haiku").unwrap().connections = vec!["claude-child-win".into()];
    let plan = run(&next, &[], &[], &record);
    plan.config.validate().unwrap();
    assert!(!plan.config.connections.contains_key("claude-child-win"));
    assert!(!plan.config.models.contains_key("claude/sonnet"));
    // ラベルのあるエントリは残り、一覧は空 (= その provider のどの接続でも) になる。
    assert!(plan.config.models["anthropic/haiku"].connections.is_empty());
    assert_eq!(
        plan.config.models["anthropic/haiku"].label.as_deref(),
        Some("Haiku")
    );
    assert!(plan.record.connections.is_empty());
    assert!(kinds(&plan).contains(&NoteKind::Removed));
}

#[test]
fn removal_drops_the_connection_from_pins_that_stay_non_empty() {
    let (next, record) = created(
        "models:
  claude/sonnet: {connections: [claude-local]}
",
        &["claude"],
        &[],
    );
    assert_eq!(next.models["claude/sonnet"].connections.len(), 2);
    let plan = run(&next, &[], &[], &record);
    assert_eq!(
        plan.config.models["claude/sonnet"].connections,
        ["claude-local"]
    );
}

#[test]
fn does_not_pin_when_the_driver_would_differ() {
    // provider が claude の接続を acp driver で手作りしている一覧には足さない (検証が通らなくなる)。
    let plan = run(
        &config(
            "  claude-acp: {driver: acp, provider: claude, auth: {kind: subscription}}
models:
  claude/sonnet: {connections: [claude-acp]}
",
        ),
        &["claude"],
        &[],
        &AutoRecord::default(),
    );
    plan.config.validate().unwrap();
    assert_eq!(
        plan.config.models["claude/sonnet"].connections,
        ["claude-acp"]
    );
    assert!(plan.config.connections.contains_key("claude-child-win"));
}

#[test]
fn removes_an_unreferenced_unedited_connection_when_the_adapter_is_gone() {
    let (next, record) = created("", &["claude", "codex.app-server"], &[]);
    let plan = run(&next, &["codex"], &[], &record);
    plan.config.validate().unwrap();
    assert_eq!(win_connections(&plan.config), ["codex-child-win"]);
    assert_eq!(
        plan.record.connections.keys().collect::<Vec<_>>(),
        ["codex-child-win"]
    );
    assert!(kinds(&plan).contains(&NoteKind::Removed));
    // 手作りの接続 (別の Child や Host) は触らない。
    assert!(plan.config.connections.contains_key("claude-child-wsl"));
    assert!(plan.config.connections.contains_key("claude-local"));
}

#[test]
fn keeps_an_edited_connection_and_says_why() {
    let (mut next, record) = created("", &["claude"], &[]);
    next.connections
        .get_mut("claude-child-win")
        .unwrap()
        .show_quota = false;
    let plan = run(&next, &[], &[], &record);
    assert!(plan.config.connections.contains_key("claude-child-win"));
    assert_eq!(kinds(&plan), [NoteKind::KeptEdited, NoteKind::PlaceNoRoots]);
    // 記録は残るので、あとで編集を戻せば次の機会に消せる。
    assert!(plan.record.connections.contains_key("claude-child-win"));
}

#[test]
fn keeps_connections_referenced_by_aliases_and_combos() {
    let (next, record) = created("", &["claude", "codex.app-server", "grok-build"], &[]);
    let mut next = next;
    next.aliases.insert(
        "review".into(),
        serde_yaml_ng::from_str(
            "{connection: claude-child-win, model: sonnet, place: 'child:win'}",
        )
        .unwrap(),
    );
    next.pools.insert(
        "mix".into(),
        serde_yaml_ng::from_str(
            "{candidates: [{model: codex/gpt-5, connection: codex-child-win}]}",
        )
        .unwrap(),
    );
    next.validate().unwrap();
    let plan = run(&next, &[], &[], &record);
    plan.config.validate().unwrap();
    assert!(plan.config.connections.contains_key("claude-child-win"));
    assert!(plan.config.connections.contains_key("codex-child-win"));
    // 参照されていないものだけ消える。
    assert!(!plan.config.connections.contains_key("grok-child-win"));
    let kept: Vec<_> = plan
        .notes
        .iter()
        .filter(|n| n.kind == NoteKind::KeptReferenced)
        .map(|n| (n.subject.clone().unwrap(), n.message.clone()))
        .collect();
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(kept[0].1.contains("alias 'review'"), "{kept:?}");
    assert!(kept[1].1.contains("combo 'mix'"), "{kept:?}");
    assert_eq!(plan.record.connections.len(), 2);
}

#[test]
fn keeps_a_connection_that_a_compose_alias_needs() {
    let (mut next, record) = created("", &["claude", "codex.app-server"], &["/home/me/work"]);
    // compose alias は place `win` の claude 接続で展開される。
    next.aliases.insert(
        "agent".into(),
        serde_yaml_ng::from_str("{compose: {model: claude/sonnet, place: win}}").unwrap(),
    );
    next.materialize().unwrap();
    next.validate().unwrap();
    assert_eq!(next.aliases["agent"].connection, "claude-child-win");
    let plan = run(&next, &["codex"], &["/home/me/work"], &record);
    plan.config.validate().unwrap();
    assert!(plan.config.connections.contains_key("claude-child-win"));
    assert!(
        plan.notes
            .iter()
            .any(|n| n.kind == NoteKind::KeptComposeAlias
                && n.subject.as_deref() == Some("claude-child-win")
                && n.message.contains("alias 'agent'")),
        "{:?}",
        plan.notes
    );

    // 同じ provider の別の接続が win に残るなら、自動接続は消せる。
    next.connections.insert(
        "claude-hand-win".into(),
        serde_yaml_ng::from_str(
            "{driver: claude, provider: claude, on: 'child:win', auth: {kind: subscription}}",
        )
        .unwrap(),
    );
    let plan = run(&next, &["codex"], &["/home/me/work"], &record);
    plan.config.validate().unwrap();
    assert!(!plan.config.connections.contains_key("claude-child-win"));
    assert!(plan.config.connections.contains_key("claude-hand-win"));
    // 展開済みの alias は、消した接続ではなく残った接続を指す (commit_config と同じ展開を通してある)。
    assert_eq!(plan.config.aliases["agent"].connection, "claude-hand-win");
}

#[test]
fn a_connection_removed_by_hand_is_dismissed_and_not_recreated() {
    let (mut next, record) = created("", &["claude", "codex.app-server"], &[]);
    next.connections.remove("claude-child-win");

    let plan = run(&next, &["claude", "codex.app-server"], &[], &record);
    assert!(!plan.config.connections.contains_key("claude-child-win"));
    assert!(plan.record.dismissed_providers.contains("claude"));
    assert!(!plan.record.connections.contains_key("claude-child-win"));
    assert!(plan.record.connections.contains_key("codex-child-win"));
    assert!(!plan.config_changed && plan.record_changed);
    assert!(kinds(&plan).contains(&NoteKind::Dismissed));

    // 次の hello でも作り直さない。変更も無い。
    let (next, record) = applied(&plan);
    let again = run(&next, &["claude", "codex.app-server"], &[], &record);
    assert!(again.is_unchanged(), "{:?}", again.notes);
    assert!(kinds(&again).contains(&NoteKind::Dismissed));

    // 「作り直す」で復帰する。保存済みの adapters で、hello を待たずにその場で。
    let plan = recreate(
        &next,
        "win",
        Adapters::Reported(&strings(&["claude", "codex.app-server"])),
        &[],
        &record,
    );
    plan.config.validate().unwrap();
    assert!(plan.config.connections.contains_key("claude-child-win"));
    assert!(plan.record.dismissed_providers.is_empty());
    assert!(plan.record.connections.contains_key("claude-child-win"));
    assert!(plan.config_changed && plan.record_changed);
}

#[test]
fn recreate_forgets_stale_records_instead_of_dismissing_them_again() {
    let (mut next, record) = created("", &["claude"], &["/home/me/work"]);
    next.connections.remove("claude-child-win");
    next.places.remove("win");
    // 手で消したままの記録に対して「作り直す」をすると、接続も place も戻る。
    let plan = recreate(
        &next,
        "win",
        Adapters::Reported(&strings(&["claude"])),
        &strings(&["/home/me/work"]),
        &record,
    );
    plan.config.validate().unwrap();
    assert!(plan.config.connections.contains_key("claude-child-win"));
    assert!(plan.config.places.contains_key("win"));
    assert!(plan.record.dismissed_providers.is_empty());
    assert!(!plan.record.place_dismissed);
}

#[test]
fn creates_a_place_from_the_workspace_roots() {
    let plan = run(
        &config(""),
        &["claude"],
        &["C:\\Users\\me\\work", "D:\\repos", "C:\\Users\\me\\work"],
        &AutoRecord::default(),
    );
    plan.config.validate().unwrap();
    let place = &plan.config.places["win"];
    assert_eq!(place.on, Machine::Child("win".into()));
    assert_eq!(place.cwd.as_deref(), Some("C:\\Users\\me\\work"));
    assert_eq!(place.roots, ["C:\\Users\\me\\work", "D:\\repos"]);
    assert_eq!(plan.record.place.as_ref().unwrap().name, "win");
    assert!(kinds(&plan).contains(&NoteKind::PlaceCreated));
}

#[test]
fn place_is_not_created_when_the_child_already_has_one() {
    let existing = config(
        "places:
  win-main: {on: 'child:win', cwd: /work, roots: [/work]}
",
    );
    let plan = run(
        &existing,
        &["claude"],
        &["/home/me/work"],
        &AutoRecord::default(),
    );
    assert_eq!(plan.config.places.len(), 1);
    assert!(plan.record.place.is_none());
    assert!(kinds(&plan).contains(&NoteKind::PlaceExists));

    // 別の Child の place や、同じ名前の Host の place では「ある」とみなさず、名前だけ避ける。
    let others = config(
        "places:
  win: {on: host}
  wsl: {on: 'child:wsl', cwd: /work, roots: [/work]}
",
    );
    let plan = run(
        &others,
        &["claude"],
        &["/home/me/work"],
        &AutoRecord::default(),
    );
    assert_eq!(plan.config.places["win-2"].on, Machine::Child("win".into()));
    assert_eq!(plan.record.place.as_ref().unwrap().name, "win-2");
}

#[test]
fn place_is_skipped_without_usable_roots_and_after_a_manual_delete() {
    let plan = run(&config(""), &["claude"], &[], &AutoRecord::default());
    assert!(kinds(&plan).contains(&NoteKind::PlaceNoRoots));
    let plan = run(
        &config(""),
        &["claude"],
        &["relative/dir"],
        &AutoRecord::default(),
    );
    assert!(plan.config.places.is_empty());
    assert!(kinds(&plan).contains(&NoteKind::PlaceInvalidRoots));

    let (mut next, record) = created("", &["claude"], &["/home/me/work"]);
    next.places.remove("win");
    let plan = run(&next, &["claude"], &["/home/me/work"], &record);
    assert!(plan.config.places.is_empty());
    assert!(plan.record.place_dismissed && plan.record.place.is_none());
    assert!(kinds(&plan).contains(&NoteKind::PlaceDismissed));
    // 二度目も作らない。
    let (next, record) = applied(&plan);
    assert!(run(&next, &["claude"], &["/home/me/work"], &record).is_unchanged());
}

#[test]
fn the_place_stays_when_adapters_are_gone() {
    let (next, record) = created("", &["claude"], &["/home/me/work"]);
    let plan = run(&next, &[], &["/home/me/work"], &record);
    assert!(plan.config.places.contains_key("win"));
    assert!(plan.record.place.is_some());
    assert!(!plan.config.connections.contains_key("claude-child-win"));
}

#[test]
fn child_names_that_are_not_slugs_do_nothing() {
    for name in ["a..b", "..", "bad name", "a/b", ""] {
        let plan = reconcile(
            &config(""),
            name,
            Adapters::Reported(&strings(&REAL_ADAPTERS)),
            &strings(&["/work"]),
            &AutoRecord::default(),
        );
        assert!(plan.is_unchanged(), "{name:?}");
        assert_eq!(kinds(&plan), [NoteKind::InvalidChildName], "{name:?}");
        assert_eq!(plan.config, config(""));
    }
}

#[test]
fn a_second_run_reports_no_change() {
    let (next, record) = created("", &REAL_ADAPTERS, &["/home/me/work"]);
    let plan = run(&next, &REAL_ADAPTERS, &["/home/me/work"], &record);
    assert!(plan.is_unchanged(), "{:?}", plan.notes);
    assert_eq!(plan.config, next);
    assert_eq!(plan.record, record);
    // 変更が無くても、作らなかった理由は出る。
    assert!(kinds(&plan).contains(&NoteKind::Exists));
    assert!(kinds(&plan).contains(&NoteKind::PlaceExists));
}

#[test]
fn unreported_adapters_neither_create_nor_remove() {
    let (next, record) = created("", &["claude"], &[]);
    let plan = reconcile(&next, "win", Adapters::NotReported, &[], &record);
    assert!(plan.is_unchanged());
    assert!(plan.config.connections.contains_key("claude-child-win"));
    // 手で消された記録だけは更新する。
    let mut next = next;
    next.connections.remove("claude-child-win");
    let plan = reconcile(&next, "win", Adapters::NotReported, &[], &record);
    assert!(plan.record.dismissed_providers.contains("claude"));
    assert!(!plan.config_changed);
}

#[test]
fn a_change_that_fails_validation_is_dropped() {
    // すでに同じ名前の別物がある設定でも、検証に通らない形にはしない (ここでは place の cwd が roots の外)。
    let mut broken = config("");
    broken.places.insert(
        "wsl-bad".into(),
        Place {
            on: Machine::Child("wsl".into()),
            isolation: Isolation::Local,
            cwd: Some("/elsewhere".into()),
            roots: vec!["/work".into()],
            description: None,
        },
    );
    let plan = run(
        &broken,
        &["claude"],
        &["/home/me/work"],
        &AutoRecord::default(),
    );
    assert!(kinds(&plan).contains(&NoteKind::Rejected));
    assert_eq!(plan.config, broken);
    assert!(plan.is_unchanged());
}

#[test]
fn the_record_round_trips_as_children_json() {
    let (_, record) = created("", &REAL_ADAPTERS, &["/home/me/work"]);
    let mut record = record;
    record.dismissed_providers.insert("grok".into());
    let json = serde_json::to_value(&record).unwrap();
    assert_eq!(
        json["connections"]["claude-child-win"]["provider"],
        "claude"
    );
    assert_eq!(
        json["connections"]["claude-child-win"]["hash"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    assert_eq!(json["place"]["name"], "win");
    assert_eq!(json["dismissed_providers"], serde_json::json!(["grok"]));
    assert!(json.get("place_dismissed").is_none());
    assert_eq!(serde_json::from_value::<AutoRecord>(json).unwrap(), record);
    // 空の記録でも読め、古い・足りない項目も既定になる。
    assert_eq!(
        serde_json::from_str::<AutoRecord>("{}").unwrap(),
        AutoRecord::default()
    );
}

#[test]
fn the_hash_ignores_key_order_and_changes_with_content() {
    let a: Connection = serde_yaml_ng::from_str(
        "{driver: claude, auth: {kind: subscription}, on: 'child:win', provider: claude}",
    )
    .unwrap();
    let b: Connection = serde_yaml_ng::from_str(
        "{provider: claude, on: 'child:win', auth: {kind: subscription}, driver: claude}",
    )
    .unwrap();
    assert_eq!(connection_digest(&a), connection_digest(&b));
    let mut c = a.clone();
    c.show_quota = false;
    assert_ne!(connection_digest(&a), connection_digest(&c));
}

// purge

fn purge_fixture() -> (ConfigV2, AutoRecord) {
    created(
        "",
        &["claude", "codex.app-server", "grok-build"],
        &["/home/me/work"],
    )
}

#[test]
fn purge_removes_untouched_unreferenced_connections_and_the_place() {
    let (next, record) = purge_fixture();
    let plan = purge(&next, &record);
    plan.config.validate().unwrap();
    assert!(win_connections(&plan.config).is_empty());
    assert!(!plan.config.places.contains_key("win"));
    assert!(plan.record.connections.is_empty() && plan.record.place.is_none());
    assert!(kinds(&plan).contains(&NoteKind::PlaceRemoved));
    // 手作りの接続は残る。
    assert!(plan.config.connections.contains_key("claude-child-wsl"));
}

#[test]
fn purge_keeps_edited_and_referenced_connections() {
    let (mut next, record) = purge_fixture();
    next.connections
        .get_mut("grok-child-win")
        .unwrap()
        .data_policy = DataPolicy::Unknown;
    next.aliases.insert(
        "review".into(),
        serde_yaml_ng::from_str(
            "{connection: claude-child-win, model: sonnet, place: 'child:win'}",
        )
        .unwrap(),
    );
    next.pools.insert(
        "mix".into(),
        serde_yaml_ng::from_str(
            "{candidates: [{model: codex/gpt-5, connection: codex-child-win}]}",
        )
        .unwrap(),
    );
    let plan = purge(&next, &record);
    plan.config.validate().unwrap();
    assert_eq!(
        win_connections(&plan.config),
        ["claude-child-win", "codex-child-win", "grok-child-win"]
    );
    let mut notes = kinds(&plan);
    notes.sort_by_key(|kind| *kind as u8);
    assert!(notes.contains(&NoteKind::KeptEdited));
    assert_eq!(
        notes
            .iter()
            .filter(|k| **k == NoteKind::KeptReferenced)
            .count(),
        2
    );
}

#[test]
fn purge_keeps_a_place_that_other_settings_refer_to() {
    for (label, extra) in [
        (
            "compose",
            "aliases:\n  agent: {compose: {model: claude/sonnet, place: win}}\n",
        ),
        (
            "toolset team",
            "toolsets:\n  lead: {team: {models: [claude/sonnet], toolsets: [], places: [win]}}\n",
        ),
        (
            "alias team",
            "aliases:\n  boss: {connection: claude-local, model: sonnet, place: local, team: {models: [claude/sonnet], toolsets: [], places: [win]}}\nplaces:\n  local: {on: host}\n",
        ),
    ] {
        let (next, record) = created("", &["claude"], &["/home/me/work"]);
        let mut value = serde_yaml_ng::to_value(&next).unwrap();
        let extra: serde_yaml_ng::Value = serde_yaml_ng::from_str(extra).unwrap();
        for (section, entries) in extra.as_mapping().unwrap() {
            let target = value
                .as_mapping_mut()
                .unwrap()
                .entry(section.clone())
                .or_insert_with(|| serde_yaml_ng::Value::Mapping(Default::default()));
            for (key, entry) in entries.as_mapping().unwrap() {
                target
                    .as_mapping_mut()
                    .unwrap()
                    .insert(key.clone(), entry.clone());
            }
        }
        let next = ConfigV2::from_yaml_str(&serde_yaml_ng::to_string(&value).unwrap())
            .unwrap_or_else(|error| panic!("{label}: {error}"));
        let plan = purge(&next, &record);
        plan.config.validate().unwrap();
        assert!(plan.config.places.contains_key("win"), "{label}");
        assert!(
            kinds(&plan).contains(&NoteKind::PlaceKeptReferenced),
            "{label}: {:?}",
            plan.notes
        );
        assert!(plan.record.place.is_some(), "{label}");
    }
}

#[test]
fn purge_keeps_an_edited_place() {
    let (mut next, record) = purge_fixture();
    next.places.get_mut("win").unwrap().description = Some("my place".into());
    let plan = purge(&next, &record);
    assert!(plan.config.places.contains_key("win"));
    assert!(kinds(&plan).contains(&NoteKind::PlaceKeptEdited));
}

#[test]
fn purge_of_an_empty_record_changes_nothing() {
    let plan = purge(&config(""), &AutoRecord::default());
    assert!(plan.is_unchanged());
    assert!(plan.notes.is_empty());
}

// 宣言 id

#[test]
fn acp_connections_carry_a_bundled_declaration_id() {
    let declarations: Vec<String> = kotoyose_protocol::bundled_declarations()
        .into_iter()
        .map(|declaration| declaration.id)
        .collect();
    // 実機の名前でも、別名 (`agy`・`antigravity`・`cursor`・`grok`) でも、宣言 id で書く。
    for adapters in [
        &REAL_ADAPTERS[..],
        &["antigravity", "cursor", "grok"],
        &["agy", "cursor-cli", "grok-cli"],
    ] {
        let plan = run(&config(""), adapters, &[], &AutoRecord::default());
        let acp: Vec<_> = plan
            .config
            .connections
            .iter()
            .filter(|(_, c)| c.driver == Driver::Acp && c.on == Placement::Child("win".into()))
            .collect();
        assert_eq!(acp.len(), 3, "{adapters:?}");
        for (name, connection) in acp {
            let provider = connection.provider.as_deref().unwrap();
            assert!(
                declarations.iter().any(|id| id == provider),
                "{name}: {provider} is not a bundled declaration id"
            );
        }
        let provider_of = |name: &str| plan.config.connections[name].provider.clone().unwrap();
        assert_eq!(provider_of("agy-child-win"), "agy-cli");
        assert_eq!(provider_of("cursor-child-win"), "cursor-cli");
        assert_eq!(provider_of("grok-child-win"), "grok-build");
    }
    // claude / codex はそのまま (宣言 id が provider と同じ)。
    let plan = run(&config(""), &REAL_ADAPTERS, &[], &AutoRecord::default());
    assert_eq!(
        plan.config.connections["claude-child-win"]
            .provider
            .as_deref(),
        Some("claude")
    );
    assert_eq!(
        plan.config.connections["codex-child-win"]
            .provider
            .as_deref(),
        Some("codex")
    );
}

#[test]
fn records_keep_the_normalized_provider_while_connections_use_declaration_ids() {
    let (mut next, record) = created("", &REAL_ADAPTERS, &[]);
    let recorded: Vec<_> = record
        .connections
        .iter()
        .map(|(name, entry)| (name.as_str(), entry.provider.as_str()))
        .collect();
    assert_eq!(
        recorded,
        [
            ("agy-child-win", "antigravity"),
            ("claude-child-win", "claude"),
            ("codex-child-win", "codex"),
            ("cursor-child-win", "cursor"),
            ("grok-child-win", "grok"),
        ]
    );
    // 手で消すと、dismissed も正規化名で残り、次の hello でも作り直さない。
    next.connections.remove("agy-child-win");
    let plan = run(&next, &REAL_ADAPTERS, &[], &record);
    assert!(plan.record.dismissed_providers.contains("antigravity"));
    assert!(!plan.config.connections.contains_key("agy-child-win"));
    // adapter が消えれば、宣言 id で書いた接続も記録の正規化名で照合して消せる。
    let (next, record) = created("", &REAL_ADAPTERS, &[]);
    let plan = run(&next, &["claude"], &[], &record);
    assert_eq!(win_connections(&plan.config), ["claude-child-win"]);
}

#[test]
fn hand_made_declaration_id_connections_count_as_existing() {
    let existing = config(
        "  agy-hand: {driver: acp, provider: agy-cli, on: 'child:win', auth: {kind: subscription}}
  cursor-hand: {driver: acp, provider: cursor-cli, on: 'child:win', auth: {kind: subscription}}
  grok-hand: {driver: acp, provider: grok-build, on: 'child:win', auth: {kind: subscription}}
",
    );
    let plan = run(&existing, &REAL_ADAPTERS, &[], &AutoRecord::default());
    assert_eq!(
        win_connections(&plan.config),
        [
            "agy-hand",
            "claude-child-win",
            "codex-child-win",
            "cursor-hand",
            "grok-hand"
        ]
    );
    let exists: Vec<_> = plan
        .notes
        .iter()
        .filter(|n| n.kind == NoteKind::Exists)
        .map(|n| n.subject.as_deref().unwrap())
        .collect();
    assert_eq!(exists, ["agy-hand", "cursor-hand", "grok-hand"]);
}

#[test]
fn copies_policy_from_a_host_connection_written_with_a_declaration_id() {
    let plan = run(
        &config(
            "  agy-local: {driver: acp, provider: agy-cli, auth: {kind: subscription}, data_policy: unknown, show_quota: false}
",
        ),
        &["agy-cli"],
        &[],
        &AutoRecord::default(),
    );
    let connection = &plan.config.connections["agy-child-win"];
    assert_eq!(connection.data_policy, DataPolicy::Unknown);
    assert!(!connection.show_quota);
}

// YAML の往復

#[test]
fn the_planned_config_round_trips_through_yaml_and_settles() {
    let (mut next, record) = created("", &REAL_ADAPTERS, &["/home/me/work"]);
    next.aliases.insert(
        "agent".into(),
        serde_yaml_ng::from_str("{compose: {model: claude/sonnet, place: win}}").unwrap(),
    );
    let plan = run(&next, &REAL_ADAPTERS, &["/home/me/work"], &record);
    let (materialized, yaml) = next.into_materialized_yaml().unwrap();
    assert!(plan.is_unchanged());

    // compose alias は YAML 上では `compose:` のまま (展開した項目は保存しない)。
    let document: serde_yaml_ng::Value = serde_yaml_ng::from_str(&yaml).unwrap();
    let agent = document["aliases"]["agent"].as_mapping().unwrap();
    assert_eq!(agent.len(), 1, "{agent:?}");
    assert!(agent.contains_key("compose"));

    let reloaded = ConfigV2::from_yaml_str(&yaml).unwrap();
    assert_eq!(reloaded.aliases["agent"].connection, "claude-child-win");
    assert!(reloaded.aliases["agent"].compose.is_some());
    let again = run(&reloaded, &REAL_ADAPTERS, &["/home/me/work"], &record);
    assert!(again.is_unchanged(), "{:?}", again.notes);
    assert_eq!(again.config, materialized);

    // 計画が返す設定そのものも、保存して読み戻せば同じ。
    let plan = run(
        &config(""),
        &REAL_ADAPTERS,
        &["/home/me/work"],
        &AutoRecord::default(),
    );
    let (_, yaml) = plan.config.clone().into_materialized_yaml().unwrap();
    let reloaded = ConfigV2::from_yaml_str(&yaml).unwrap();
    let again = run(&reloaded, &REAL_ADAPTERS, &["/home/me/work"], &plan.record);
    assert!(again.is_unchanged(), "{:?}", again.notes);
}

// 削除は 1 件ずつ

#[test]
fn a_removal_that_fails_validation_is_kept_without_losing_other_changes() {
    let (mut next, record) = created("", &["claude", "codex.app-server"], &[]);
    // claude/sonnet の effort は claude 接続を要る。claude の接続は自動の 1 件だけなので、消すと検証が落ちる。
    next.models.insert(
        "claude/sonnet".into(),
        serde_yaml_ng::from_str("{effort: high}").unwrap(),
    );
    next.connections.remove("claude-local");
    next.connections.remove("claude-child-wsl");
    next.validate().unwrap();
    // claude と codex が消え、grok が増える。
    let plan = run(&next, &["grok-build"], &[], &record);
    plan.config.validate().unwrap();
    assert!(plan.config.connections.contains_key("claude-child-win"));
    assert!(!plan.config.connections.contains_key("codex-child-win"));
    assert!(plan.config.connections.contains_key("grok-child-win"));
    let rejected: Vec<_> = plan
        .notes
        .iter()
        .filter(|n| n.kind == NoteKind::Rejected)
        .map(|n| n.subject.as_deref())
        .collect();
    assert_eq!(rejected, [Some("claude-child-win")]);
    assert!(kinds(&plan).contains(&NoteKind::Created));
    assert!(kinds(&plan).contains(&NoteKind::Removed));
    // 残した接続の記録は消さない。
    assert!(plan.record.connections.contains_key("claude-child-win"));
    assert!(!plan.record.connections.contains_key("codex-child-win"));
    assert!(plan.record.connections.contains_key("grok-child-win"));
}

// compose alias の保護

fn with_compose_aliases(next: &mut ConfigV2, aliases: &[(&str, &str)]) {
    for (name, model) in aliases {
        next.aliases.insert(
            (*name).into(),
            serde_yaml_ng::from_str(&format!("{{compose: {{model: {model}, place: win}}}}"))
                .unwrap(),
        );
    }
    next.materialize().unwrap();
    next.validate().unwrap();
}

#[test]
fn purge_keeps_connections_a_compose_alias_needs_and_the_place_it_points_to() {
    let (mut next, record) = created("", &["claude", "codex.app-server"], &["/home/me/work"]);
    with_compose_aliases(&mut next, &[("agent", "claude/sonnet")]);
    let plan = purge(&next, &record);
    plan.config.validate().unwrap();
    // place は compose alias が指しているので残り、その place で動く claude の接続も残る。
    assert!(plan.config.places.contains_key("win"));
    assert_eq!(win_connections(&plan.config), ["claude-child-win"]);
    assert!(kinds(&plan).contains(&NoteKind::KeptComposeAlias));
    assert!(kinds(&plan).contains(&NoteKind::PlaceKeptReferenced));
    assert!(plan.record.connections.contains_key("claude-child-win"));
    assert!(!plan.record.connections.contains_key("codex-child-win"));

    // 同じ provider の手作りの接続が win にあれば、自動の接続は消せる。
    next.connections.insert(
        "claude-hand-win".into(),
        serde_yaml_ng::from_str(
            "{driver: claude, provider: claude, on: 'child:win', auth: {kind: subscription}}",
        )
        .unwrap(),
    );
    let plan = purge(&next, &record);
    plan.config.validate().unwrap();
    assert_eq!(win_connections(&plan.config), ["claude-hand-win"]);
    assert!(plan.record.connections.is_empty());
}

#[test]
fn the_compose_protection_repeats_until_every_alias_is_covered() {
    let (mut next, record) = created(
        "",
        &["claude", "codex.app-server", "grok-build"],
        &["/home/me/work"],
    );
    // claude と codex の compose alias はそれぞれ別の接続を要る。grok を使う alias は無い。
    with_compose_aliases(
        &mut next,
        &[
            ("agent-claude", "claude/sonnet"),
            ("agent-codex", "codex/gpt-5"),
        ],
    );
    let plan = run(&next, &[], &["/home/me/work"], &record);
    plan.config.validate().unwrap();
    assert_eq!(
        win_connections(&plan.config),
        ["claude-child-win", "codex-child-win"]
    );
    let saved: Vec<_> = plan
        .notes
        .iter()
        .filter(|n| n.kind == NoteKind::KeptComposeAlias)
        .map(|n| (n.subject.as_deref().unwrap(), n.message.clone()))
        .collect();
    assert_eq!(saved.len(), 2, "{saved:?}");
    assert!(saved[0].1.contains("agent-claude") && saved[0].0 == "claude-child-win");
    assert!(saved[1].1.contains("agent-codex") && saved[1].0 == "codex-child-win");
    assert!(
        plan.notes
            .iter()
            .any(|n| n.kind == NoteKind::Removed && n.subject.as_deref() == Some("grok-child-win"))
    );
    assert_eq!(plan.record.connections.len(), 2);
    // 収まった結果は安定していて、次の hello でも変わらない。
    let (next, record) = applied(&plan);
    assert!(run(&next, &[], &["/home/me/work"], &record).is_unchanged());
}

// 引数の細部

#[test]
fn roots_that_normalize_to_the_same_path_are_listed_once() {
    let plan = run(
        &config(""),
        &["claude"],
        &[
            "C:\\Users\\Me\\Work",
            "c:/users/me/work/",
            "D:\\repos",
            "/home/me/./work/../work",
            "/home/me/work",
        ],
        &AutoRecord::default(),
    );
    plan.config.validate().unwrap();
    // 保存するのは元の文字列 (最初に現れたもの)。
    assert_eq!(
        plan.config.places["win"].roots,
        [
            "C:\\Users\\Me\\Work",
            "D:\\repos",
            "/home/me/./work/../work"
        ]
    );
    assert_eq!(
        plan.config.places["win"].cwd.as_deref(),
        Some("C:\\Users\\Me\\Work")
    );
}

#[test]
fn the_hash_only_covers_managed_fields() {
    let connection: Connection = serde_yaml_ng::from_str(
        "{driver: acp, provider: agy-cli, on: 'child:win', auth: {kind: subscription}}",
    )
    .unwrap();
    // 固定の JSON の hash。項目が増えても、この値が変わらないこと。
    assert_eq!(
        connection_digest(&connection),
        digest(json!({
            "driver": "acp",
            "auth": {"kind": "subscription", "config_dir": null, "home": null},
            "on": "child:win",
            "provider": "agy-cli",
            "data_policy": "no_training",
            "show_quota": true,
            "env": {},
        }))
    );
    // 認証ディレクトリを足すのも手での編集。
    let mut edited = connection.clone();
    edited.auth = AuthConfig::Subscription {
        config_dir: Some("~/agy".into()),
        home: None,
    };
    assert_ne!(connection_digest(&connection), connection_digest(&edited));

    let place = Place {
        on: Machine::Child("win".into()),
        isolation: Isolation::Local,
        cwd: Some("/work".into()),
        roots: vec!["/work".into()],
        description: None,
    };
    assert_eq!(
        place_digest(&place),
        digest(json!({
            "on": "child:win",
            "isolation": "local",
            "cwd": "/work",
            "roots": ["/work"],
            "description": null,
        }))
    );
}
