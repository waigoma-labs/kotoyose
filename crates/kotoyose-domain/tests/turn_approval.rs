use kotoyose_domain::{approval::*, *};

fn alias(surface: Surface, approval: ApprovalMode, preset: Option<PresetId>) -> Alias {
    Alias {
        surface,
        approval,
        approval_preset: preset,
        ..Default::default()
    }
}

fn config_with(alias: Alias, client: ClientPolicy) -> ConfigV2 {
    let mut config = ConfigV2::default();
    config.aliases.insert("agent".into(), alias);
    config.clients.insert("app".into(), client);
    config
}

fn client(max_surface: Surface, allow_full: bool) -> ClientPolicy {
    ClientPolicy {
        aliases: vec!["agent".into()],
        places: vec![Placement::Local],
        max_surface,
        allow_full,
        ..Default::default()
    }
}

#[test]
fn approval_decision_serde() {
    for (decision, name) in [
        (ApprovalDecision::AllowOnce, "allow_once"),
        (ApprovalDecision::AllowForSession, "allow_for_session"),
        (ApprovalDecision::RejectOnce, "reject_once"),
    ] {
        assert_eq!(serde_json::to_value(decision).unwrap(), name);
        assert_eq!(
            serde_json::from_value::<ApprovalDecision>(name.into()).unwrap(),
            decision
        );
    }
}

#[test]
fn legacy_alias_keeps_legacy_variant_and_never_becomes_a_policy() {
    for surface in [Surface::Read, Surface::Write, Surface::Full] {
        for approval in [ApprovalMode::Auto, ApprovalMode::Client] {
            assert_eq!(
                alias_approval(&alias(surface, approval, None)),
                TurnApproval::Legacy { surface, approval }
            );
        }
    }
    assert_eq!(
        alias_approval(&alias(
            Surface::Full,
            ApprovalMode::Auto,
            Some(PresetId::EditAutoAsk)
        )),
        TurnApproval::Policy(ApprovalPolicy::preset(PresetId::EditAutoAsk))
    );
}

#[test]
fn turn_approval_ceiling_and_has_ask() {
    let legacy = |surface, approval| TurnApproval::Legacy { surface, approval };
    assert_eq!(
        legacy(Surface::Write, ApprovalMode::Auto).ceiling(),
        Surface::Write
    );
    assert!(!legacy(Surface::Write, ApprovalMode::Auto).has_ask());
    assert!(legacy(Surface::Read, ApprovalMode::Client).has_ask());
    let policy = TurnApproval::Policy(ApprovalPolicy::preset(PresetId::EditAutoAsk));
    assert_eq!(policy.ceiling(), Surface::Write);
    assert!(policy.has_ask());
    assert!(!TurnApproval::Policy(ApprovalPolicy::preset(PresetId::EditAuto)).has_ask());
}

#[test]
fn ceiling_follows_the_path_the_alias_takes() {
    assert_eq!(
        alias_ceiling(&alias(Surface::Write, ApprovalMode::Auto, None)),
        Surface::Write
    );
    assert_eq!(
        alias_ceiling(&alias(
            Surface::Read,
            ApprovalMode::Auto,
            Some(PresetId::Full)
        )),
        Surface::Full
    );
    assert_eq!(
        alias_ceiling(&alias(
            Surface::Full,
            ApprovalMode::Auto,
            Some(PresetId::ReadOnly)
        )),
        Surface::Read
    );
}

#[test]
fn client_without_allow_full_never_gets_a_full_ceiling() {
    for a in [
        alias(Surface::Full, ApprovalMode::Auto, None),
        alias(Surface::Full, ApprovalMode::Client, None),
        alias(Surface::Read, ApprovalMode::Auto, Some(PresetId::Full)),
        alias(Surface::Write, ApprovalMode::Client, Some(PresetId::Full)),
    ] {
        let config = config_with(a, client(Surface::Full, false));
        assert!(matches!(
            authorize_alias(&config.clients["app"], "agent", &config),
            Err(DomainError::PermissionDenied(_))
        ));
        let config = config_with(config.aliases["agent"].clone(), client(Surface::Full, true));
        assert!(authorize_alias(&config.clients["app"], "agent", &config).is_ok());
    }
}

#[test]
fn read_only_preset_runs_at_read_so_a_stale_full_surface_does_not_block_it() {
    let config = config_with(
        alias(Surface::Full, ApprovalMode::Auto, Some(PresetId::ReadOnly)),
        client(Surface::Read, false),
    );
    assert!(authorize_alias(&config.clients["app"], "agent", &config).is_ok());
}

#[test]
fn restricted_approval_is_read_only_for_preset_and_legacy_aliases() {
    assert_eq!(
        restricted_approval(&alias(
            Surface::Full,
            ApprovalMode::Client,
            Some(PresetId::Full)
        )),
        TurnApproval::Policy(ApprovalPolicy::preset(PresetId::ReadOnly))
    );
    assert_eq!(
        restricted_approval(&alias(Surface::Full, ApprovalMode::Client, None)),
        TurnApproval::Legacy {
            surface: Surface::Read,
            approval: ApprovalMode::Auto,
        }
    );
    assert!(
        !restricted_approval(&alias(
            Surface::Full,
            ApprovalMode::Client,
            Some(PresetId::AskAll)
        ))
        .has_ask()
    );
}

#[test]
fn consented_approval_caps_at_write_and_never_allows_commands() {
    let cases = [
        (Surface::Full, ApprovalMode::Client, Some(PresetId::Full)),
        (Surface::Full, ApprovalMode::Auto, None),
        (Surface::Full, ApprovalMode::Client, None),
        (
            Surface::Write,
            ApprovalMode::Auto,
            Some(PresetId::EditAutoAsk),
        ),
        (Surface::Read, ApprovalMode::Auto, Some(PresetId::ReadOnly)),
    ];
    for (surface, approval, preset) in cases {
        let TurnApproval::Policy(policy) = consented_approval(&alias(surface, approval, preset))
        else {
            panic!("consent always yields a policy");
        };
        assert!(policy.ceiling <= Surface::Write, "{surface:?} {preset:?}");
        assert_eq!(policy.rule(ToolClass::Execute), Rule::Deny);
        assert_eq!(policy.rule(ToolClass::Other), Rule::Deny);
        // 個別承認の許可 (セッション許可) でも実行は Allow に上がらない。
        let granted = policy.with_grants(&ToolClass::ALL.into_iter().collect());
        assert_eq!(granted.rule(ToolClass::Execute), Rule::Deny);
    }
    // 読み取り専用の alias は読み取り専用のまま。
    assert_eq!(
        consented_approval(&alias(Surface::Read, ApprovalMode::Auto, None)).ceiling(),
        Surface::Read
    );
}

fn tools(names: &[&str]) -> Option<Vec<String>> {
    Some(names.iter().map(|n| (*n).to_string()).collect())
}

#[test]
fn hidden_bash_is_removed_from_the_list_or_disallowed() {
    // 明示の一覧からは Bash だけを外し、他の道具は残す。
    let (list, disallowed) = claude_tool_selection(tools(&["Read", "Bash", "Edit"]), true, false);
    assert_eq!(list, tools(&["Read", "Edit"]));
    assert_eq!(disallowed, vec!["Bash".to_string()]);
    // Bash だけの一覧は空になる。空は既定の道具 (Bash を含む) の意味なので、Bash は使えない道具としても渡す。
    let (list, disallowed) = claude_tool_selection(tools(&["Bash"]), true, false);
    assert_eq!(list, tools(&[]));
    assert_eq!(disallowed, vec!["Bash".to_string()]);
    // 一覧がなければ Bash を使えない道具として渡す。
    let (list, disallowed) = claude_tool_selection(None, true, false);
    assert_eq!(list, None);
    assert_eq!(disallowed, vec!["Bash".to_string()]);
}

#[test]
fn bash_is_kept_when_not_hidden() {
    let (list, disallowed) = claude_tool_selection(tools(&["Read", "Bash"]), false, false);
    assert_eq!(list, tools(&["Read", "Bash"]));
    assert!(disallowed.is_empty());
    assert_eq!(claude_tool_selection(None, false, false), (None, vec![]));
}

#[test]
fn agent_is_hidden_only_with_delegation() {
    let (list, disallowed) = claude_tool_selection(None, false, true);
    assert_eq!(list, None);
    assert_eq!(disallowed, vec!["Agent".to_string()]);
    let (list, disallowed) = claude_tool_selection(tools(&["Read", "Agent", "Bash"]), false, true);
    assert_eq!(list, tools(&["Read", "Bash"]));
    assert_eq!(disallowed, vec!["Agent".to_string()]);
    // Agent だけの一覧は空になる。空は既定の道具の意味なので、Agent は使えない道具としても渡す。
    let (list, disallowed) = claude_tool_selection(tools(&["Agent"]), false, true);
    assert_eq!(list, tools(&[]));
    assert_eq!(disallowed, vec!["Agent".to_string()]);
    let (list, disallowed) = claude_tool_selection(tools(&["Read", "Agent"]), false, false);
    assert_eq!(list, tools(&["Read", "Agent"]));
    assert!(disallowed.is_empty());
}

#[test]
fn bash_and_agent_are_both_hidden() {
    let (list, disallowed) = claude_tool_selection(tools(&["Read", "Bash", "Agent"]), true, true);
    assert_eq!(list, tools(&["Read"]));
    assert_eq!(disallowed, vec!["Bash".to_string(), "Agent".to_string()]);
}
