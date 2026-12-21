use kotoyose_domain::{approval::*, *};

const CLASSES: [ToolClass; 4] = [
    ToolClass::Read,
    ToolClass::Edit,
    ToolClass::Execute,
    ToolClass::Other,
];

#[test]
fn preset_table_matches_spec() {
    use PresetId::*;
    use Rule::*;
    use Surface::{Read, Write};
    let expected = [
        (ReadOnly, "Read only", Read, [Allow, Deny, Deny, Deny]),
        (
            AskAll,
            "Ask for everything but reads",
            Write,
            [Allow, Ask, Ask, Ask],
        ),
        (
            EditAuto,
            "Auto edit, no commands",
            Write,
            [Allow, Allow, Deny, Deny],
        ),
        (
            EditAutoAsk,
            "Auto edit, ask for the rest",
            Write,
            [Allow, Allow, Ask, Ask],
        ),
        (
            Auto,
            "Auto (provider reviews risky actions)",
            Surface::Full,
            [Allow, Ask, Ask, Ask],
        ),
        (Full, "Allow everything", Surface::Full, [Allow; 4]),
    ];
    assert_eq!(DEFAULT_PRESET, EditAutoAsk);
    assert_eq!(
        PRESETS.map(|row| (
            row.id,
            row.label,
            row.policy.ceiling,
            CLASSES.map(|class| row.policy.rule(class))
        )),
        expected
    );
    for row in PRESETS {
        assert_eq!(ApprovalPolicy::preset(row.id), row.policy);
        assert_eq!(
            row.policy.has_ask(),
            matches!(row.id, EditAutoAsk | AskAll | Auto)
        );
        assert_eq!(row.policy.provider_auto, row.id == Auto);
    }
}

#[test]
fn legacy_mapping() {
    for (surface, id) in [
        (Surface::Read, PresetId::ReadOnly),
        (Surface::Write, PresetId::EditAuto),
        (Surface::Full, PresetId::Full),
    ] {
        assert_eq!(
            ApprovalPolicy::from_legacy(surface, ApprovalMode::Auto),
            ApprovalPolicy::preset(id)
        );
        let client = ApprovalPolicy::from_legacy(surface, ApprovalMode::Client);
        assert_eq!(client.ceiling, surface);
        assert_eq!(CLASSES.map(|class| client.rule(class)), [Rule::Ask; 4]);
    }
}

#[test]
fn tool_kind_classes() {
    use ToolClass::*;
    assert_eq!(
        TOOL_KIND_CLASSES,
        &[
            ("read", Read),
            ("search", Read),
            ("think", Read),
            ("edit", Edit),
            ("write", Edit),
            ("delete", Edit),
            ("move", Edit),
            ("execute", Execute),
        ]
    );
    for &(kind, class) in TOOL_KIND_CLASSES {
        assert_eq!(ToolClass::of_kind(kind), class);
    }
    for kind in ["fetch", "", "READ"] {
        assert_eq!(ToolClass::of_kind(kind), Other);
    }
}

#[test]
fn grants_only_lift_ask() {
    let policy = ApprovalPolicy::preset(PresetId::EditAutoAsk);
    let granted = policy.with_grants(&[ToolClass::Execute].into());
    assert_eq!(granted.ceiling, policy.ceiling);
    assert_eq!(
        CLASSES.map(|class| granted.rule(class)),
        [Rule::Allow, Rule::Allow, Rule::Allow, Rule::Ask]
    );
    let read = ApprovalPolicy::preset(PresetId::ReadOnly);
    assert_eq!(
        read.with_grants(&[ToolClass::Read, ToolClass::Edit].into()),
        read
    );
}

#[test]
fn preset_allowed_by_client_cap() {
    let mut client = ClientPolicy {
        max_surface: Surface::Write,
        ..Default::default()
    };
    assert!(!preset_allowed(&client, PresetId::Full));
    assert!(preset_allowed(&client, PresetId::AskAll));
    client.max_surface = Surface::Read;
    assert!(!preset_allowed(&client, PresetId::EditAuto));
    assert!(preset_allowed(&client, PresetId::ReadOnly));
    client.max_surface = Surface::Full;
    assert!(!preset_allowed(&client, PresetId::Full));
    client.allow_full = true;
    assert!(preset_allowed(&client, PresetId::Full));
}

#[test]
fn flat_alias_preset_respects_client_cap() {
    let mut config = ConfigV2::default();
    let alias = Alias {
        surface: Surface::Read,
        approval: ApprovalMode::Client,
        approval_preset: Some(PresetId::Full),
        ..Default::default()
    };
    assert_eq!(alias_policy(&alias), ApprovalPolicy::preset(PresetId::Full));
    config.aliases.insert("agent".into(), alias);
    let mut client = ClientPolicy {
        aliases: vec!["agent".into()],
        places: vec![Placement::Local],
        max_surface: Surface::Full,
        ..Default::default()
    };
    assert!(matches!(
        authorize_alias(&client, "agent", &config),
        Err(DomainError::PermissionDenied(_))
    ));
    client.allow_full = true;
    assert!(authorize_alias(&client, "agent", &config).is_ok());
}

#[test]
fn child_full_validation_follows_the_preset_ceiling() {
    let mut config = ConfigV2::from_yaml_str(
        "version: 2\nconnections:\n  account: {driver: claude, auth: {kind: subscription}, on: 'child:win'}\naliases:\n  agent: {connection: account, model: sonnet, place: 'child:win'}\nclients:\n  app: {aliases: [agent], places: ['child:win'], max_surface: full}\n"
    ).unwrap();
    let alias = config.aliases.get_mut("agent").unwrap();
    alias.approval_preset = Some(PresetId::Full);
    assert_eq!(
        config.validate().unwrap_err().to_string(),
        "validation: child full surface requires client allow_full"
    );
    // preset がある alias は preset の上限で動くため、旧 surface の full は上限に影響しない。
    let alias = config.aliases.get_mut("agent").unwrap();
    alias.surface = Surface::Full;
    alias.approval_preset = Some(PresetId::ReadOnly);
    assert!(config.validate().is_ok());
}

#[test]
fn effort_table_matches_spec() {
    for (driver, steps) in [
        (
            Driver::Claude,
            &["low", "medium", "high", "xhigh", "max"][..],
        ),
        (
            Driver::Codex,
            &["none", "minimal", "low", "medium", "high", "xhigh"][..],
        ),
        (
            Driver::Openai,
            &["none", "minimal", "low", "medium", "high"][..],
        ),
        (Driver::Acp, &[][..]),
    ] {
        assert_eq!(effort_steps(driver), steps);
    }
}

#[test]
fn preset_yaml_is_optional_and_kebab_case() {
    let alias: Alias = serde_yaml_ng::from_str("approval_preset: edit-auto-ask").unwrap();
    assert_eq!(alias.approval_preset, Some(PresetId::EditAutoAsk));
    assert!(
        serde_yaml_ng::to_string(&alias)
            .unwrap()
            .contains("approval_preset: edit-auto-ask")
    );
    assert!(
        !serde_yaml_ng::to_string(&Alias::default())
            .unwrap()
            .contains("approval_preset")
    );
    assert!(serde_yaml_ng::from_str::<Alias>("approval_preset: unknown").is_err());
}

#[test]
fn alias_policy_uses_legacy_fields_without_preset() {
    let alias = Alias {
        surface: Surface::Write,
        approval: ApprovalMode::Client,
        approval_preset: None,
        ..Default::default()
    };
    let policy = alias_policy(&alias);
    assert_eq!(policy.ceiling, Surface::Write);
    assert_eq!(CLASSES.map(|class| policy.rule(class)), [Rule::Ask; 4]);
}

#[test]
fn approval_enum_order_and_wire_values() {
    assert!(Rule::Allow < Rule::Ask && Rule::Ask < Rule::Deny);
    for (class, name) in CLASSES
        .into_iter()
        .zip(["read", "edit", "execute", "other"])
    {
        assert_eq!(serde_json::to_value(class).unwrap(), name);
        assert_eq!(
            serde_json::from_value::<ToolClass>(name.into()).unwrap(),
            class
        );
    }
    for (rule, name) in [
        (Rule::Allow, "allow"),
        (Rule::Ask, "ask"),
        (Rule::Deny, "deny"),
    ] {
        assert_eq!(serde_json::to_value(rule).unwrap(), name);
        assert_eq!(serde_json::from_value::<Rule>(name.into()).unwrap(), rule);
    }
    for (id, name) in [
        (PresetId::ReadOnly, "read-only"),
        (PresetId::EditAuto, "edit-auto"),
        (PresetId::EditAutoAsk, "edit-auto-ask"),
        (PresetId::AskAll, "ask-all"),
        (PresetId::Auto, "auto"),
        (PresetId::Full, "full"),
    ] {
        assert_eq!(serde_json::to_value(id).unwrap(), name);
        assert_eq!(serde_json::from_value::<PresetId>(name.into()).unwrap(), id);
    }
}

#[test]
fn tool_class_names_round_trip_and_match_serde() {
    for class in CLASSES {
        assert_eq!(ToolClass::from_name(class.name()), Some(class));
        assert_eq!(serde_json::to_value(class).unwrap(), class.name());
    }
    // 旧実装が種別名を保存していた値などは、許可として復元しない。
    assert_eq!(ToolClass::from_name("write"), None);
    assert_eq!(ToolClass::from_name(""), None);
}

#[test]
fn auto_preset_is_gated_like_full_and_never_loosens_restricted_turns() {
    let mut client = ClientPolicy {
        max_surface: Surface::Full,
        ..Default::default()
    };
    assert!(!preset_allowed(&client, PresetId::Auto));
    client.allow_full = true;
    assert!(preset_allowed(&client, PresetId::Auto));
    client.allow_full = false;
    client.max_surface = Surface::Write;
    assert!(!preset_allowed(&client, PresetId::Auto));

    let alias = Alias {
        approval_preset: Some(PresetId::Auto),
        ..Default::default()
    };
    assert!(alias_approval(&alias).provider_auto());
    // 制限された turn は読み取り専用のまま、provider の自動レビューにも任せない。
    let restricted = restricted_approval(&alias);
    assert!(!restricted.provider_auto());
    assert_eq!(
        restricted,
        TurnApproval::Policy(ApprovalPolicy::preset(PresetId::ReadOnly))
    );
    // 同意あり turn は Write 上限と execute / other の拒否を保ち、自動レビューを外す。
    let TurnApproval::Policy(consented) = consented_approval(&alias) else {
        panic!("a preset alias stays a policy");
    };
    assert!(!consented.provider_auto);
    assert_eq!(consented.ceiling, Surface::Write);
    assert_eq!(consented.rule(ToolClass::Execute), Rule::Deny);
    assert_eq!(consented.rule(ToolClass::Other), Rule::Deny);
    // provider の自動レビューは、持たない上限より寛容として扱う。
    // 上限が full (すべて Allow) なら auto を受け入れる。auto を持たない ask 系の上限は受け入れない。
    assert!(ApprovalPolicy::preset(PresetId::Auto).within(ApprovalPolicy::preset(PresetId::Full)));
    assert!(
        !ApprovalPolicy::preset(PresetId::Auto)
            .within(ApprovalPolicy::preset(PresetId::EditAutoAsk))
    );
    assert!(
        ApprovalPolicy::preset(PresetId::AskAll).within(ApprovalPolicy::preset(PresetId::Auto))
    );
}

#[test]
fn auto_mode_support_by_driver() {
    assert_eq!(AutoMode::of(Driver::Claude, false), AutoMode::Native);
    assert_eq!(AutoMode::of(Driver::Codex, false), AutoMode::Native);
    assert_eq!(AutoMode::of(Driver::Openai, true), AutoMode::Unsupported);
    assert_eq!(AutoMode::of(Driver::Acp, false), AutoMode::Unsupported);
    assert_eq!(AutoMode::of(Driver::Acp, true), AutoMode::Native);
}

fn question(id: &str, options: &[&str], multi: bool, other: bool) -> ApprovalQuestion {
    ApprovalQuestion {
        id: id.into(),
        question: format!("{id}?"),
        options: options
            .iter()
            .map(|label| QuestionOption {
                label: (*label).into(),
                description: String::new(),
            })
            .collect(),
        multi_select: multi,
        allow_other: other,
        ..Default::default()
    }
}

#[test]
fn answers_are_validated_against_the_questions() {
    let questions = [
        question("a", &["x", "y"], false, false),
        question("b", &["p", "q"], true, true),
    ];
    let answers = |pairs: &[(&str, &[&str])]| -> QuestionAnswers {
        pairs
            .iter()
            .map(|(id, values)| {
                (
                    (*id).to_owned(),
                    values.iter().map(|v| (*v).to_owned()).collect(),
                )
            })
            .collect()
    };
    assert!(validate_answers(&questions, &answers(&[("a", &["x"]), ("b", &["p", "q"])])).is_ok());
    // 自由記述は許す質問だけ。
    assert!(
        validate_answers(
            &questions,
            &answers(&[("a", &["x"]), ("b", &["free text"])])
        )
        .is_ok()
    );
    for bad in [
        answers(&[("a", &["x"])]),
        answers(&[("a", &["z"]), ("b", &["p"])]),
        answers(&[("a", &["x", "y"]), ("b", &["p"])]),
        answers(&[("a", &["x"]), ("b", &[])]),
        answers(&[("a", &["x"]), ("b", &["p"]), ("c", &["p"])]),
    ] {
        assert!(validate_answers(&questions, &bad).is_err(), "{bad:?}");
    }
    // 複数選択は選択肢数 (+ 自由記述 1 件) まで、重複は不可。
    assert!(
        validate_answers(
            &questions,
            &answers(&[("a", &["x"]), ("b", &["p", "q", "z"])])
        )
        .is_ok()
    );
    assert!(
        validate_answers(
            &questions,
            &answers(&[("a", &["x"]), ("b", &["p", "q", "z", "w"])])
        )
        .is_err()
    );
    assert!(validate_answers(&questions, &answers(&[("a", &["x"]), ("b", &["p", "p"])])).is_err());
    let long = "x".repeat(ANSWER_TEXT_MAX_CHARS + 1);
    assert!(
        validate_answers(
            &questions,
            &answers(&[("a", &["x"]), ("b", &[long.as_str()])])
        )
        .is_err()
    );
    // 選択肢のない質問は自由記述になる。
    let free = [question("t", &[], false, false)];
    assert!(validate_answers(&free, &answers(&[("t", &["anything"])])).is_ok());
}

#[test]
fn background_commands_are_classified_without_joining_the_approval_free_list() {
    use kotoyose_domain::delegation::{BACKGROUND_TOOLS, DELEGATION_TOOLS, background_tool_kind};
    // 承認を省く一覧とは重ならない。
    for tool in BACKGROUND_TOOLS {
        assert!(!DELEGATION_TOOLS.contains(&tool), "{tool}");
    }
    assert_eq!(background_tool_kind("start_command"), Some("execute"));
    assert_eq!(background_tool_kind("command_status"), Some("read"));
    assert_eq!(background_tool_kind("cancel_command"), Some("read"));
    // 委譲の道具や未知の名前は対象外。
    for tool in DELEGATION_TOOLS
        .into_iter()
        .chain(["", "Start_Command", "x"])
    {
        assert_eq!(background_tool_kind(tool), None, "{tool}");
    }
    for tool in BACKGROUND_TOOLS {
        assert!(background_tool_kind(tool).is_some(), "{tool}");
    }
    // start_command は Bash と同じ分類。status / cancel は、どの preset でも確認なしで通る分類。
    assert_eq!(
        ToolClass::of_kind(background_tool_kind("start_command").unwrap()),
        ToolClass::Execute
    );
    for preset in PRESETS {
        for tool in ["command_status", "cancel_command"] {
            let class = ToolClass::of_kind(background_tool_kind(tool).unwrap());
            assert_eq!(
                preset.policy.rule(class),
                Rule::Allow,
                "{:?} / {tool}",
                preset.id
            );
        }
    }
}

#[test]
fn may_execute_follows_the_execute_rule() {
    use PresetId::*;
    let policy = |id| TurnApproval::Policy(ApprovalPolicy::preset(id));
    for (id, expected) in [
        (ReadOnly, false),
        (EditAuto, false),
        (AskAll, true),
        (EditAutoAsk, true),
        (Auto, true),
        (Full, true),
    ] {
        assert_eq!(policy(id).may_execute(), expected, "{id:?}");
    }
    let legacy = |surface, approval| TurnApproval::Legacy { surface, approval };
    assert!(!legacy(Surface::Read, ApprovalMode::Auto).may_execute());
    assert!(!legacy(Surface::Write, ApprovalMode::Auto).may_execute());
    assert!(legacy(Surface::Full, ApprovalMode::Auto).may_execute());
    assert!(legacy(Surface::Read, ApprovalMode::Client).may_execute());
}

#[test]
fn execute_asks_only_when_a_callback_decides() {
    use PresetId::*;
    let policy = |id| TurnApproval::Policy(ApprovalPolicy::preset(id));
    for (id, expected) in [
        (ReadOnly, false),
        (EditAuto, false),
        (AskAll, true),
        (EditAutoAsk, true),
        // provider の自動モードは callback が来ないことがあるので、札を求めない。
        (Auto, false),
        (Full, false),
    ] {
        assert_eq!(policy(id).execute_asks(), expected, "{id:?}");
    }
    let legacy = |surface, approval| TurnApproval::Legacy { surface, approval };
    assert!(legacy(Surface::Read, ApprovalMode::Client).execute_asks());
    assert!(!legacy(Surface::Full, ApprovalMode::Auto).execute_asks());
    assert!(!legacy(Surface::Write, ApprovalMode::Auto).execute_asks());
}

#[test]
fn execute_may_ask_includes_the_provider_auto_mode() {
    use PresetId::*;
    let policy = |id| TurnApproval::Policy(ApprovalPolicy::preset(id));
    for (id, expected) in [
        (ReadOnly, false),
        (EditAuto, false),
        (AskAll, true),
        (EditAutoAsk, true),
        // provider の自動モードでも callback が来ることがある (札は求めないが、確認に進みうる)。
        (Auto, true),
        (Full, false),
    ] {
        assert_eq!(policy(id).execute_may_ask(), expected, "{id:?}");
    }
    let legacy = |surface, approval| TurnApproval::Legacy { surface, approval };
    assert!(legacy(Surface::Read, ApprovalMode::Client).execute_may_ask());
    assert!(!legacy(Surface::Full, ApprovalMode::Auto).execute_may_ask());
}
