//! サイドチャットのモデルの選び直し。同じ接続ではセッションを再開し、接続が変わるときは記録を渡し直す。
use super::*;

const TAG: &str = "<main-conversation-update>";

/// `claude` (model-main / model-other)、別の claude 接続 `claude2` (model-second)、openai の `local`、
/// 学習されうる `learning`、CLI の `codex` を持つ設定。
fn model_config() -> ConfigV2 {
    let mut config = config();
    config.connections.insert(
        "claude2".into(),
        connection(Driver::Claude, DataPolicy::NoTraining),
    );
    config.connections.insert(
        "local".into(),
        Connection {
            auth: AuthConfig::LocalLlm {
                base_url: "http://localhost:9".into(),
            },
            ..connection(Driver::Openai, DataPolicy::NoTraining)
        },
    );
    for (reference, connection) in [
        ("claude/model-main", "claude"),
        ("claude/model-other", "claude"),
        ("claude/model-second", "claude2"),
        ("claude/model-learning", "learning"),
        ("openai/model-open", "local"),
        ("codex/model-codex", "codex"),
    ] {
        config.models.insert(
            reference.into(),
            ModelOverride {
                connections: vec![connection.into()],
                efforts: vec!["low".into(), "high".into()],
                ..ModelOverride::default()
            },
        );
    }
    config.aliases.insert(
        "open".into(),
        Alias {
            connection: "local".into(),
            model: "model-open".into(),
            ..Alias::default()
        },
    );
    config.validate().expect("fixture config");
    config
}

fn model_world(forkable: bool) -> World {
    let driver = Recorder::new(forkable);
    let shared: Arc<dyn AgentDriver> = driver.clone();
    let drivers: HashMap<String, Arc<dyn AgentDriver>> =
        ["claude", "claude2", "codex", "learning", "local"]
            .map(|name| (name.to_owned(), shared.clone()))
            .into();
    let state = AppState::with_drivers(
        model_config(),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
        drivers,
    );
    World {
        app: build_router(state.clone()),
        state,
        driver,
    }
}

impl World {
    /// モデルを選んで質問する (effort は指定しない)。返すのはサイドチャットの会話キー。
    async fn choose(&self, parent: &str, text: &str, id: &str, model: &str) -> String {
        self.choose_with(parent, text, id, model, Value::Null).await
    }

    async fn choose_with(
        &self,
        parent: &str,
        text: &str,
        id: &str,
        model: &str,
        effort: Value,
    ) -> String {
        let response = self
            .ask(
                parent,
                json!({"text": text, "request_id": id, "selection": {"model": model, "effort": effort}}),
            )
            .await;
        let status = response.status();
        let key = response
            .headers()
            .get("x-conversation-key")
            .map(|value| value.to_str().unwrap().to_owned());
        let body = text_body(response).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        key.expect("x-conversation-key")
    }
}

fn system(req: &TurnRequest) -> String {
    req.system_prompt.clone().unwrap_or_default()
}

fn texts(req: &TurnRequest) -> Vec<String> {
    req.messages
        .iter()
        .map(|message| match &message.content {
            kotoyose_protocol::MessageContent::Text(text) => text.clone(),
            other => format!("{other:?}"),
        })
        .collect()
}

fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

#[tokio::test]
async fn another_model_on_the_same_connection_keeps_the_cli_session() {
    let world = model_world(true);
    world.turn("main", "work", "investigate the failure").await;

    // 最初の質問から別のモデルでも、元のセッションから分岐する。
    let key = world
        .choose("work", "what broke?", "q1", "claude/model-other")
        .await;
    let first = world.driver.last();
    assert_eq!(first.model, "model-other");
    assert_eq!(
        first
            .fork_from
            .as_ref()
            .map(|fork| fork.session_id.as_str()),
        Some("session-1")
    );
    assert_eq!(first.resume_session_id, None);
    assert!(first.only_tools.is_some() && first.mcps.is_empty());

    // 選んだモデルは、指定の無い次の質問でも使う。
    world.question("work", "and then?", "q2").await;
    let second = world.driver.last();
    assert_eq!(second.model, "model-other");
    assert_eq!(second.resume_session_id.as_deref(), Some("session-2"));
    assert_eq!(second.fork_from, None);
    assert!(!system(&second).contains("Handoff"), "{}", system(&second));

    // 途中で元のモデルと effort へ戻すと、元の指定 (alias 名) に戻り、同じセッションを再開する。
    world
        .choose_with("work", "back", "q3", "claude/model-main", json!("high"))
        .await;
    let third = world.driver.last();
    assert_eq!(third.model, "model-main");
    assert_eq!(third.resume_session_id.as_deref(), Some("session-2"));
    assert!(!system(&third).contains("Handoff"), "{}", system(&third));
    assert!(!system(&third).contains("Earlier side questions"));

    let rows = world.rows(&key).await;
    let used: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row.metadata["rewind_target"]["model"].as_str().unwrap(),
                row.model.as_str(),
                row.metadata["run_connection"]["connection"]
                    .as_str()
                    .unwrap(),
            )
        })
        .collect();
    assert_eq!(used[0].0, "model-other");
    assert!(
        used[0].1.starts_with("adhoc:claude/model-other/-/local"),
        "{used:?}"
    );
    assert_eq!((used[1].0, used[1].1), (used[0].0, used[0].1));
    assert_eq!(used[2], ("model-main", "main", "claude"));
    // 元の会話は、行もモデルも設定も変わらない。
    let parent = world.rows("work").await;
    assert_eq!(parent.len(), 1);
    assert_eq!(parent[0].model, "main");
    world.turn("main", "work", "continue").await;
    assert_eq!(world.driver.last().model, "model-main");
    assert_eq!(
        world.driver.last().resume_session_id.as_deref(),
        Some("session-1")
    );
}

#[tokio::test]
async fn another_connection_passes_the_parent_and_the_side_rounds_once() {
    let world = model_world(true);
    world.turn("main", "work", "investigate the failure").await;
    world.question("work", "what broke?", "q1").await;

    // claude → openai: 元の会話は文章で、サイドチャットの往復はメッセージで渡す。
    let key = world
        .choose("work", "say more", "q2", "openai/model-open")
        .await;
    let open = world.driver.last();
    assert_eq!(open.model, "model-open");
    assert_eq!(
        (open.fork_from.as_ref(), open.resume_session_id.as_deref()),
        (None, None)
    );
    assert_eq!(
        texts(&open),
        ["what broke?", "answer to what broke?", "say more"]
    );
    assert_eq!(count(&system(&open), "User: investigate the failure"), 1);
    assert!(!system(&open).contains("what broke?"), "{}", system(&open));
    world.question("work", "and more", "q3").await;
    let again = world.driver.last();
    assert_eq!(again.model, "model-open");
    assert_eq!(texts(&again).len(), 5);
    assert_eq!(count(&system(&again), "User: investigate the failure"), 1);

    // openai → claude: 再開せず、元の会話と往復を 1 回ずつ渡す。
    world
        .choose("work", "back to claude", "q4", "claude/model-main")
        .await;
    let back = world.driver.last();
    assert_eq!(
        (back.fork_from.as_ref(), back.resume_session_id.as_deref()),
        (None, None)
    );
    assert_eq!(texts(&back), ["back to claude"]);
    let block = system(&back);
    for once in [
        "User: investigate the failure",
        "User: what broke?",
        "User: say more",
        "User: and more",
    ] {
        assert_eq!(count(&block, once), 1, "{once}: {block}");
    }
    assert!(!block.contains("back to claude"), "{block}");

    // その続きは新しいセッションを再開し、文章には始めた時点までの往復だけを足す。
    world.question("work", "continue here", "q5").await;
    let next = world.driver.last();
    assert_eq!(next.resume_session_id.as_deref(), Some("session-5"));
    assert_eq!(system(&next), block);

    // claude の別の接続へ: 同じく渡し直し、全部の往復が入る。
    world
        .choose("work", "second account", "q6", "claude/model-second")
        .await;
    let second = world.driver.last();
    assert_eq!(second.model, "model-second");
    assert_eq!(
        (
            second.fork_from.as_ref(),
            second.resume_session_id.as_deref()
        ),
        (None, None)
    );
    let block = system(&second);
    for once in [
        "User: investigate the failure",
        "User: what broke?",
        "User: back to claude",
        "User: continue here",
    ] {
        assert_eq!(count(&block, once), 1, "{once}: {block}");
    }
    assert_eq!(world.rows(&key).await.len(), 6);
}

#[tokio::test]
async fn an_openai_parent_can_move_to_claude_and_back() {
    let world = model_world(true);
    world.turn("open", "work", "investigate the failure").await;
    world.question("work", "what broke?", "q1").await;
    assert_eq!(world.driver.last().model, "model-open");
    assert_eq!(texts(&world.driver.last()).len(), 3);

    world
        .choose("work", "ask claude", "q2", "claude/model-main")
        .await;
    let claude = world.driver.last();
    assert_eq!(
        (
            claude.fork_from.as_ref(),
            claude.resume_session_id.as_deref()
        ),
        (None, None)
    );
    assert_eq!(texts(&claude), ["ask claude"]);
    let block = system(&claude);
    assert_eq!(count(&block, "User: investigate the failure"), 1, "{block}");
    assert_eq!(count(&block, "User: what broke?"), 1, "{block}");

    // 元の接続へ戻ると、前と同じようにメッセージで組み直す。
    world
        .choose("work", "ask open", "q3", "openai/model-open")
        .await;
    let back = world.driver.last();
    assert_eq!(back.model, "model-open");
    assert_eq!(texts(&back).len(), 7);
    assert!(!system(&back).contains("investigate the failure"));
}

#[tokio::test]
async fn the_running_turn_reference_reaches_each_new_session_exactly_once() {
    let world = model_world(true);
    world.turn("main", "work", "investigate the failure").await;
    let held = world.hold("work", "hold: check the logs").await;
    let in_messages = |req: &TurnRequest| {
        texts(req)
            .iter()
            .map(|text| count(text, TAG))
            .sum::<usize>()
    };
    let steps = [
        // (選ぶモデル, この依頼に添える回数)
        ("claude/model-main", 1),
        // 同じ接続ではセッションを再開するので、添えた分が残っている。
        ("claude/model-other", 0),
        // 接続が変わると新しいセッションなので、添え直す。
        ("claude/model-second", 1),
        ("claude/model-second", 0),
        // openai は毎回組み直すので、毎回 1 回。
        ("openai/model-open", 1),
        ("openai/model-open", 1),
        ("claude/model-main", 1),
    ];
    for (number, (model, expected)) in steps.iter().enumerate() {
        world
            .choose("work", &format!("q{number}"), &format!("r{number}"), model)
            .await;
        let req = world.driver.last();
        assert_eq!(in_messages(&req), *expected, "{number} {model}");
        assert!(!system(&req).contains(TAG), "{number} {model}");
    }
    world.driver.release();
    text_body(held).await;
}

#[tokio::test]
async fn a_first_question_on_another_connection_is_carried_as_text() {
    let world = model_world(true);
    world.turn("main", "work", "investigate the failure").await;
    world
        .choose("work", "what broke?", "q1", "claude/model-second")
        .await;
    let first = world.driver.last();
    assert_eq!(
        (first.fork_from.as_ref(), first.resume_session_id.as_deref()),
        (None, None)
    );
    assert_eq!(count(&system(&first), "User: investigate the failure"), 1);
    world.question("work", "and then?", "q2").await;
    let second = world.driver.last();
    assert_eq!(second.model, "model-second");
    assert_eq!(second.resume_session_id.as_deref(), Some("session-2"));
    assert_eq!(count(&system(&second), "User: investigate the failure"), 1);
    assert!(!system(&second).contains("Earlier side questions"));
}

/// 最初の質問が記録を残さず失敗した後に、接続を替えて聞き直しても、元の会話は 1 回だけ渡る。
#[tokio::test]
async fn a_first_question_asked_again_after_a_switch_does_not_carry_the_parent_twice() {
    let world = model_world(true);
    world.turn("main", "work", "investigate the failure").await;
    let id = world
        .state
        .sessions
        .record_received(InteractionRecord {
            conversation_key: Some("side-failed".into()),
            model: "main".into(),
            api_key_name: Some("admin".into()),
            metadata: json!({
                "side_of": "work", "turn_origin": "side", "side_request_id": "old",
                "side_run": {"alias": "adhoc:claude/model-second/-/local", "connection": "claude2",
                             "model": "model-second", "effort": null, "cwd": null, "place": "local"},
                "side_fork": true, "side_cut": world.rows("work").await[0].id,
                "side_reference": null, "side_reference_row": null,
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    world
        .state
        .sessions
        .record_failed(id, "boom")
        .await
        .unwrap();

    world
        .choose_with("work", "again", "q1", "claude/model-main", json!("high"))
        .await;
    assert!(world.driver.last().fork_from.is_some());
    world.question("work", "and then?", "q2").await;
    let next = world.driver.last();
    assert_eq!(next.resume_session_id.as_deref(), Some("session-2"));
    assert!(!system(&next).contains("Handoff"), "{}", system(&next));
}

#[tokio::test]
async fn the_choice_is_shown_after_a_reload_until_a_new_side_chat() {
    let world = model_world(true);
    world.turn("main", "work", "start").await;
    let view = world.side("work").await;
    assert_eq!(
        view["model"]["current"],
        json!({"model": "claude/model-main", "effort": "high", "connection": "claude"})
    );
    assert_eq!(view["model"]["main"], view["model"]["current"]);
    let options = view["model"]["options"].as_array().unwrap();
    let option = |reference: &str| {
        options
            .iter()
            .find(|option| option["model"] == reference)
            .cloned()
    };
    assert_eq!(
        option("openai/model-open").unwrap()["disabled"],
        Value::Null
    );
    assert_eq!(
        option("claude/model-second").unwrap()["efforts"],
        json!(["low", "high"])
    );
    // CLI の agent のモデルは出さない。学習されうる接続のモデルは理由つきで選べない。
    assert_eq!(option("codex/model-codex"), None);
    assert!(
        option("claude/model-learning").unwrap()["disabled"]
            .as_str()
            .unwrap()
            .contains("consent")
    );

    let response = world
        .ask(
            "work",
            json!({"text": "q", "request_id": "q1", "selection": {"model": "claude/model-other", "effort": "low"}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    text_body(response).await;
    assert_eq!(world.driver.last().reasoning_effort.as_deref(), Some("low"));
    let view = world.side("work").await;
    assert_eq!(
        view["model"]["current"],
        json!({"model": "claude/model-other", "effort": "low", "connection": "claude"})
    );
    assert_eq!(
        view["model"]["main"],
        json!({"model": "claude/model-main", "effort": "high", "connection": "claude"})
    );

    assert_eq!(
        world.delete("/admin/chat/side/work").await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        world.side("work").await["model"]["current"],
        json!({"model": "claude/model-main", "effort": "high", "connection": "claude"})
    );
}

#[tokio::test]
async fn a_choice_the_side_chat_cannot_run_is_refused_without_a_turn() {
    let world = model_world(true);
    world.turn("main", "work", "start").await;
    world.question("work", "q", "q1").await;
    let before = world.driver.requests().len();
    for (selection, status, code) in [
        (
            json!({"model": "claude/nope"}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_model_unavailable",
        ),
        (
            json!({"model": "codex/model-codex"}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_model_unavailable",
        ),
        (
            json!({"model": "claude/model-other", "effort": "max"}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_model_unavailable",
        ),
        (
            json!({"model": "claude/model-learning"}),
            StatusCode::FORBIDDEN,
            "side_consent_required",
        ),
        (
            json!({"effort": "low"}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_invalid_request",
        ),
        (
            json!("claude/model-other"),
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_invalid_request",
        ),
    ] {
        let response = world
            .ask(
                "work",
                json!({"text": "q", "request_id": "bad", "selection": selection}),
            )
            .await;
        assert_eq!(response.status(), status, "{selection}");
        assert_eq!(json_body(response).await["error"]["code"], code);
    }
    assert_eq!(world.driver.requests().len(), before);
}

#[tokio::test]
async fn a_request_cannot_move_the_folder_place_or_tools() {
    let world = model_world(true);
    world.turn("main", "work", "start").await;
    let response = world
        .ask(
            "work",
            json!({
                "text": "q", "request_id": "q1", "cwd": "/tmp", "place": "child:box", "tools": ["Bash"],
                "model": "claude/model-second", "reasoning_effort": "low",
                "selection": {
                    "model": "claude/model-other", "cwd": "/tmp",
                    "place": "elsewhere", "toolset": "all", "approval": "full", "mcps": ["tracker"],
                },
            }),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    text_body(response).await;
    let req = world.driver.last();
    assert_eq!(req.model, "model-other");
    assert_eq!(req.cwd, None);
    assert!(req.only_tools.is_some() && req.mcps.is_empty() && req.approvals.is_none());
    let TurnApproval::Policy(policy) = req.approval else {
        panic!("a side turn uses a deny-all policy");
    };
    assert_eq!(policy.rules.execute, Rule::Deny);
}

#[tokio::test]
async fn a_row_from_the_previous_version_goes_on() {
    let world = model_world(true);
    world.turn("main", "work", "start").await;
    // 選択の無い版の行: `run_connection` も `side_text_through` も無い。
    let id = world
        .state
        .sessions
        .record_received(InteractionRecord {
            conversation_key: Some("side-old".into()),
            model: "main".into(),
            api_key_name: Some("admin".into()),
            prompt: "old question".into(),
            metadata: json!({
                "side_of": "work", "turn_origin": "side", "side_request_id": "old",
                "side_run": {"alias": "main", "connection": "claude", "model": "model-main",
                             "effort": "high", "cwd": null, "place": "local"},
                "side_fork": true, "side_cut": null, "side_reference": null, "side_reference_row": null,
                "rewind_target": {"driver": "claude", "model": "model-main", "cwd": null, "place": "local"},
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    world
        .state
        .sessions
        .record_live_completion_with_reference(
            id,
            "old answer",
            None,
            None,
            kotoyose_storage::RuntimeCompletion {
                session_id: Some("old-session"),
                turn_ref: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        world.side("work").await["model"]["current"]["model"],
        "claude/model-main"
    );
    world.question("work", "go on", "q1").await;
    let next = world.driver.last();
    assert_eq!(next.model, "model-main");
    assert_eq!(next.resume_session_id.as_deref(), Some("old-session"));
    world
        .choose("work", "switch", "q2", "claude/model-other")
        .await;
    let switched = world.driver.last();
    assert_eq!(switched.model, "model-other");
    assert_eq!(switched.resume_session_id.as_deref(), Some("old-session"));
    assert!(!system(&switched).contains("Earlier side questions"));
}

/// `claude/model-shared` を 2 つの claude 接続・学習されうる接続・Child の接続が提供する設定。
fn shared_world() -> World {
    let mut config = model_config();
    let mut keyed = connection(Driver::Claude, DataPolicy::NoTraining);
    keyed.auth = serde_json::from_value(json!({"kind": "api_key", "env": "SIDE_KEY"})).unwrap();
    config.connections.insert("keyed".into(), keyed);
    config.connections.insert(
        "remote".into(),
        Connection {
            on: Placement::Child("box".into()),
            ..connection(Driver::Claude, DataPolicy::NoTraining)
        },
    );
    config.models.insert(
        "claude/model-shared".into(),
        ModelOverride {
            connections: ["claude", "keyed", "learning", "remote"]
                .map(String::from)
                .into(),
            efforts: vec!["low".into(), "high".into()],
            ..ModelOverride::default()
        },
    );
    config.validate().expect("fixture config");
    let driver = Recorder::new(true);
    let shared: Arc<dyn AgentDriver> = driver.clone();
    let drivers: HashMap<String, Arc<dyn AgentDriver>> = [
        "claude", "claude2", "codex", "keyed", "learning", "local", "remote",
    ]
    .map(|name| (name.to_owned(), shared.clone()))
    .into();
    let state = AppState::with_drivers(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
        drivers,
    );
    World {
        app: build_router(state.clone()),
        state,
        driver,
    }
}

impl World {
    async fn connect(&self, id: &str, connection: Value) -> axum::response::Response {
        self.ask(
            "work",
            json!({"text": "q", "request_id": id, "selection": {
                "model": "claude/model-shared", "effort": "low", "connection": connection,
            }}),
        )
        .await
    }

    /// 直近の質問の行に残った接続。
    async fn ran_on(&self) -> String {
        let key = self.side("work").await["side_conversation_key"]
            .as_str()
            .unwrap()
            .to_owned();
        let rows = self.rows(&key).await;
        rows.last().unwrap().metadata["run_connection"]["connection"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

#[tokio::test]
async fn the_status_lists_a_models_connections_without_secrets_or_urls() {
    let world = shared_world();
    world.turn("main", "work", "start").await;
    let view = world.side("work").await;
    let option = |reference: &str| {
        view["model"]["options"]
            .as_array()
            .unwrap()
            .iter()
            .find(|option| option["model"] == reference)
            .cloned()
            .unwrap()
    };
    let shared = option("claude/model-shared");
    // Child の接続は挙げない。
    let offered: Vec<_> = shared["connections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|offered| {
            (
                offered["name"].as_str().unwrap(),
                offered["auth"].as_str().unwrap(),
                offered["disabled"].is_null(),
            )
        })
        .collect();
    assert_eq!(
        offered,
        [
            ("claude", "subscription", true),
            ("keyed", "api_key", true),
            ("learning", "subscription", false),
        ]
    );
    assert_eq!(shared["default_connection"], "claude");
    assert_eq!(shared["disabled"], Value::Null);
    let open = option("openai/model-open");
    assert_eq!(
        open["connections"],
        json!([{"name": "local", "auth": "other", "disabled": null, "files": false, "web_search": false}])
    );
    let text = view.to_string();
    for hidden in ["SIDE_KEY", "localhost:9"] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
}

#[tokio::test]
async fn a_chosen_connection_runs_the_question_and_a_change_of_it_alone_starts_a_new_session() {
    let world = shared_world();
    world.turn("main", "work", "investigate the failure").await;

    let response = world.connect("q1", json!("keyed")).await;
    assert_eq!(response.status(), StatusCode::OK);
    text_body(response).await;
    assert_eq!(world.ran_on().await, "keyed");
    assert_eq!(
        world.side("work").await["model"]["current"],
        json!({"model": "claude/model-shared", "effort": "low", "connection": "keyed"})
    );
    // 指定の無い次の質問も同じ接続で、同じセッションを再開する。
    world.question("work", "and then?", "q2").await;
    assert_eq!(world.ran_on().await, "keyed");
    assert_eq!(
        world.driver.last().resume_session_id.as_deref(),
        Some("session-2")
    );

    // 接続だけを替える。再開せず、元の会話と往復を文章で渡し直す。
    let response = world.connect("q3", json!("claude")).await;
    assert_eq!(response.status(), StatusCode::OK);
    text_body(response).await;
    assert_eq!(world.ran_on().await, "claude");
    let moved = world.driver.last();
    assert_eq!(moved.model, "model-shared");
    assert_eq!(
        (moved.fork_from.as_ref(), moved.resume_session_id.as_deref()),
        (None, None)
    );
    for once in ["User: investigate the failure", "User: and then?"] {
        assert_eq!(count(&system(&moved), once), 1, "{once}");
    }

    // 指定しなければ、前と同じようにいま使っている接続を選ぶ。
    world
        .choose_with("work", "same", "q4", "claude/model-shared", json!("low"))
        .await;
    assert_eq!(world.ran_on().await, "claude");

    // 前に使った接続へ戻っても、その時のセッションは続けない (間の往復を知らない)。
    let response = world.connect("q5", json!("keyed")).await;
    assert_eq!(response.status(), StatusCode::OK);
    text_body(response).await;
    let back = world.driver.last();
    assert_eq!(
        (back.fork_from.as_ref(), back.resume_session_id.as_deref()),
        (None, None)
    );
    for once in ["User: investigate the failure", "User: same"] {
        assert_eq!(count(&system(&back), once), 1, "{once}");
    }
}

#[tokio::test]
async fn without_a_connection_the_server_picks_one_as_before() {
    let world = shared_world();
    world.turn("main", "work", "start").await;
    let response = world.connect("q1", Value::Null).await;
    assert_eq!(response.status(), StatusCode::OK);
    text_body(response).await;
    assert_eq!(world.ran_on().await, "claude");
}

#[tokio::test]
async fn a_connection_that_cannot_run_the_model_is_refused_without_a_turn() {
    let world = shared_world();
    world.turn("main", "work", "start").await;
    world.question("work", "q", "q1").await;
    let before = world.driver.requests().len();
    for (connection, status, code) in [
        // 設定にあるが、このモデルを提供しない (CLI の接続を含む)。
        (
            json!("codex"),
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_model_unavailable",
        ),
        (
            json!("claude2"),
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_model_unavailable",
        ),
        // Child の接続は、提供していても使わない。
        (
            json!("remote"),
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_model_unavailable",
        ),
        (
            json!("no-such"),
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_model_unavailable",
        ),
        (
            json!("learning"),
            StatusCode::FORBIDDEN,
            "side_consent_required",
        ),
        (
            json!(1),
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_invalid_request",
        ),
    ] {
        let response = world.connect("bad", connection.clone()).await;
        assert_eq!(response.status(), status, "{connection}");
        assert_eq!(json_body(response).await["error"]["code"], code);
    }
    assert_eq!(world.driver.requests().len(), before);
}
