//! `child:<slug>` の MCP 参照。Child の場所ではそのまま Child へ送り、Host の場所では黙って捨てず 422 にする。
use super::*;

/// 場所 child の alias `remote` と、`local` (Host) の alias `fast` を持つ設定。
fn config_with(host_mcps: &[&str], child_mcps: &[&str]) -> ConfigV2 {
    let mut c = secret_mcp_config();
    let mut connection = c.connections["local"].clone();
    connection.driver = Driver::Claude;
    connection.auth = AuthConfig::Subscription {
        config_dir: None,
        home: None,
    };
    c.connections.insert("child".into(), connection);
    c.aliases.insert(
        "remote".into(),
        Alias {
            connection: "child".into(),
            model: "remote-model".into(),
            place: Placement::Child("child".into()),
            mcps: child_mcps.iter().map(|name| (*name).into()).collect(),
            ..Default::default()
        },
    );
    c.aliases.get_mut("fast").unwrap().mcps = host_mcps.iter().map(|name| (*name).into()).collect();
    c
}

#[tokio::test]
async fn a_child_turn_forwards_child_references_and_names_unchanged() {
    let (state, _) = state(
        config_with(&[], &["child:docs", "remote", "child:other"]),
        false,
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    state.child_hub.register_child_with_info(
        "child",
        tx,
        Some(kotoyose_server::child_hub::ChildHelloInfo {
            // hello にある裸の名前は、Host に同名の HTTP MCP があっても Child のもの。
            mcp: vec!["remote".into()],
            ..Default::default()
        }),
    );
    let hub = state.child_hub.clone();
    let peer = tokio::spawn(async move {
        let frame = rx.recv().await.unwrap();
        let payload = frame.payload.clone();
        hub.handle_incoming_frame(
            "child",
            kotoyose_protocol::Frame {
                stream: frame.stream,
                kind: "result".into(),
                payload: json!({"text":"ok"}),
            },
        )
        .await
        .unwrap();
        payload
    });
    let response = send(
        &build_router(state),
        request(
            "POST",
            "/admin/chat/completions",
            json!({"model":"remote","messages":[{"role":"user","content":"hi"}]}),
            None,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let payload = peer.await.unwrap();
    assert_eq!(
        payload["preset"]["mcp_refs"],
        json!(["child:docs", "remote", "child:other"])
    );
}

#[tokio::test]
async fn a_child_turn_with_a_name_the_host_does_not_know_does_not_panic() {
    // Host の設定に無い名前は、Child の hello にあれば Child のもの。Host では引かず名前だけ送る。
    let (state, _) = state(config_with(&[], &["only-on-child"]), false);
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    state.child_hub.register_child_with_info(
        "child",
        tx,
        Some(kotoyose_server::child_hub::ChildHelloInfo {
            mcp: vec!["only-on-child".into()],
            ..Default::default()
        }),
    );
    let hub = state.child_hub.clone();
    let peer = tokio::spawn(async move {
        let frame = rx.recv().await.unwrap();
        let payload = frame.payload.clone();
        hub.handle_incoming_frame(
            "child",
            kotoyose_protocol::Frame {
                stream: frame.stream,
                kind: "result".into(),
                payload: json!({"text":"ok"}),
            },
        )
        .await
        .unwrap();
        payload
    });
    let response = send(
        &build_router(state),
        request(
            "POST",
            "/admin/chat/completions",
            json!({"model":"remote","messages":[{"role":"user","content":"hi"}]}),
            None,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        peer.await.unwrap()["preset"]["mcp_refs"],
        json!(["only-on-child"])
    );
}

#[tokio::test]
async fn a_host_turn_with_child_or_unknown_references_is_a_422() {
    for (mcps, detail) in [
        (
            ["child:docs"],
            "alias 'fast' uses child MCP 'child:docs', which requires a child place",
        ),
        (["ghost"], "alias 'fast' uses unknown MCP 'ghost'"),
    ] {
        // 検証を通らない設定 (手で組んだ状態) でも、Host の turn は panic せず断る。
        for restricted in [false, true] {
            let mut c = config_with(&mcps, &[]);
            if restricted {
                c.connections.get_mut("local").unwrap().data_policy = DataPolicy::TrainingAllowed;
            }
            let (state, capture) = mcp_secret_state(c, None);
            let response = send(
                &build_router(state),
                chat("/admin/chat/completions", "fast", false, None),
            )
            .await;
            assert_eq!(
                response.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "{mcps:?} restricted={restricted}"
            );
            let body = json_body(response).await;
            assert!(body["detail"].as_str().unwrap().contains(detail), "{body}");
            assert!(capture.0.lock().unwrap().is_empty());
        }
    }
}

/// Child の frame で運んだ警告は、SSE に出て、会話の記録にも残る。
#[tokio::test]
async fn a_warning_from_a_child_reaches_the_stream_and_the_transcript() {
    let (state, _) = state(config_with(&[], &[]), false);
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    state.child_hub.register_child("child", tx);
    let hub = state.child_hub.clone();
    tokio::spawn(async move {
        let frame = rx.recv().await.unwrap();
        for (kind, payload) in [
            (
                "event",
                json!({"type":"warning","message":"MCP 'docs' is not approved on this child"}),
            ),
            // Child 由来の警告は長さを 2000 文字までに収める。
            (
                "event",
                json!({"type":"warning","message":"あ".repeat(5000)}),
            ),
            ("result", json!({"text":"ok"})),
        ] {
            hub.handle_incoming_frame(
                "child",
                kotoyose_protocol::Frame {
                    stream: frame.stream,
                    kind: kind.into(),
                    payload,
                },
            )
            .await
            .unwrap();
        }
    });
    let app = build_router(state.clone());
    let mut turn = request(
        "POST",
        "/admin/chat/completions",
        json!({"model":"remote","stream":true,"messages":[{"role":"user","content":"hi"}]}),
        None,
    );
    for (name, value) in [("x-conversation-key", "warned"), ("x-kotoyose-events", "1")] {
        turn.headers_mut().insert(name, value.parse().unwrap());
    }
    let response = send(&app, turn).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        body.contains(r#""kind":"warning""#)
            && body.contains("MCP 'docs' is not approved on this child"),
        "{body}"
    );
    let detail = state
        .sessions
        .get_session_detail("warned", None, None, Some("admin"))
        .await
        .unwrap()
        .unwrap();
    let id = detail.interactions[0].id;
    let stored = json_body(
        send(
            &app,
            request(
                "GET",
                &format!("/admin/interactions/{id}/events?after_seq=0"),
                json!({}),
                None,
            ),
        )
        .await,
    )
    .await;
    let warnings: Vec<_> = stored["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["kind"] == "warning")
        .collect();
    assert_eq!(warnings.len(), 2, "{stored}");
    assert_eq!(
        warnings[0]["payload"]["message"],
        "MCP 'docs' is not approved on this child"
    );
    assert_eq!(
        warnings[1]["payload"]["message"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        2000
    );
}

// ---------------------------------------------------------------------------
// Host の HTTP MCP の中継 (`host_mcps`)

fn relay_info(mcp: &[&str]) -> kotoyose_server::child_hub::ChildHelloInfo {
    kotoyose_server::child_hub::ChildHelloInfo {
        features: vec![kotoyose_protocol::HOST_MCP_RELAY_FEATURE.into()],
        mcp: mcp.iter().map(|name| (*name).into()).collect(),
        ..Default::default()
    }
}

/// 中継する HTTP MCP `docs` (ヘッダーに直接書いた値を持つ) を足した設定。
fn relay_config(child_mcps: &[&str]) -> ConfigV2 {
    let mut c = config_with(&[], child_mcps);
    c.mcps.insert(
        "docs".into(),
        serde_json::from_value(json!({"type":"http","url":"https://docs.invalid/mcp","headers":{"X-Api-Key":"direct-header-value"}})).unwrap(),
    );
    c
}

struct ChildTurn {
    status: StatusCode,
    body: Value,
    /// Child が受け取った turn の payload。Host が送らなかったときは `None`。
    payload: Option<Value>,
}

/// Child (alias `remote`) に 1 回 turn を送る。Child は `reply` が返す文を結果として返す。
async fn child_turn(
    config: ConfigV2,
    info: kotoyose_server::child_hub::ChildHelloInfo,
    secrets: Option<kotoyose_storage::SecretStore>,
    reply: impl FnOnce(&Value) -> String + Send + 'static,
) -> ChildTurn {
    let state = AppState::with_drivers(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        secrets,
        HashMap::new(),
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    state
        .child_hub
        .register_child_with_info("child", tx, Some(info));
    let hub = state.child_hub.clone();
    let peer = tokio::spawn(async move {
        let frame = tokio::time::timeout(Duration::from_millis(700), rx.recv())
            .await
            .ok()
            .flatten()
            .filter(|frame| frame.kind == "turn")?;
        let payload = frame.payload.clone();
        hub.handle_incoming_frame(
            "child",
            kotoyose_protocol::Frame {
                stream: frame.stream,
                kind: "result".into(),
                payload: json!({"text": reply(&payload)}),
            },
        )
        .await
        .unwrap();
        Some(payload)
    });
    let response = send(
        &build_router(state),
        request(
            "POST",
            "/admin/chat/completions",
            json!({"model":"remote","messages":[{"role":"user","content":"hi"}]}),
            None,
        ),
    )
    .await;
    let status = response.status();
    let body = json_body(response).await;
    ChildTurn {
        status,
        body,
        payload: peer.await.unwrap(),
    }
}

#[tokio::test]
async fn host_http_mcps_are_relayed_and_only_the_childs_own_names_stay_in_mcp_refs() {
    let turn = child_turn(
        relay_config(&["child:x", "tool", "docs", "docs"]),
        relay_info(&["tool"]),
        None,
        |_| "ok".into(),
    )
    .await;
    assert_eq!(turn.status, StatusCode::OK, "{}", turn.body);
    let payload = turn.payload.unwrap();
    assert_eq!(payload["preset"]["mcp_refs"], json!(["child:x", "tool"]));
    assert_eq!(payload["host_mcps"]["names"], json!(["docs"]));
    let token = payload["host_mcps"]["token"].as_str().unwrap();
    assert!(
        token.starts_with("kyh_") && token.len() == 4 + 64,
        "{token}"
    );
    // 値は Child へ送らない。
    let sent = payload.to_string();
    assert!(!sent.contains("direct-header-value") && !sent.contains("docs.invalid"));
}

#[tokio::test]
async fn a_turn_without_relayed_mcps_sends_no_host_mcps() {
    let turn = child_turn(
        relay_config(&["child:x", "tool"]),
        relay_info(&["tool"]),
        None,
        |_| "ok".into(),
    )
    .await;
    assert_eq!(turn.status, StatusCode::OK, "{}", turn.body);
    let payload = turn.payload.unwrap();
    assert!(payload.get("host_mcps").is_none(), "{payload}");
    assert_eq!(payload["preset"]["mcp_refs"], json!(["child:x", "tool"]));
}

#[tokio::test]
async fn stdio_sse_and_unknown_names_on_a_child_turn_are_a_422_naming_alias_and_mcp() {
    let mut config = relay_config(&["docs"]);
    config.mcps.insert(
        "legacy".into(),
        serde_json::from_value(json!({"type":"sse","url":"https://legacy.invalid/sse"})).unwrap(),
    );
    for (name, detail) in [
        ("local", "not an HTTP MCP"), // stdio
        ("legacy", "not an HTTP MCP"),
        ("ghost", "unknown MCP 'ghost'"),
    ] {
        let mut config = config.clone();
        config.aliases.get_mut("remote").unwrap().mcps = vec!["docs".into(), name.into()];
        let turn = child_turn(config, relay_info(&[]), None, |_| "ok".into()).await;
        assert_eq!(turn.status, StatusCode::UNPROCESSABLE_ENTITY, "{name}");
        let message = turn.body["detail"].as_str().unwrap();
        assert!(
            message.contains("alias 'remote'") && message.contains(&format!("'{name}'")),
            "{message}"
        );
        assert!(message.contains(detail), "{message}");
        assert!(turn.payload.is_none(), "nothing is sent to the child");
    }
}

#[tokio::test]
async fn a_child_without_the_relay_feature_gets_an_explicit_error_and_no_turn() {
    // feature なし (旧 Child)。
    let turn = child_turn(
        relay_config(&["docs"]),
        kotoyose_server::child_hub::ChildHelloInfo::default(),
        None,
        |_| "ok".into(),
    )
    .await;
    assert_eq!(turn.status, StatusCode::UNPROCESSABLE_ENTITY);
    let message = turn.body["detail"].as_str().unwrap();
    assert!(
        message.contains("Child 'child' doesn't support host MCP relay")
            && message.contains("update the child app")
            && message.contains("docs"),
        "{message}"
    );
    assert!(turn.payload.is_none());
    // 中継が要らない alias (Child の名前だけ) は、旧 Child でも従来どおり動く。
    let turn = child_turn(
        relay_config(&["tool", "child:x"]),
        kotoyose_server::child_hub::ChildHelloInfo {
            mcp: vec!["tool".into()],
            ..Default::default()
        },
        None,
        |_| "ok".into(),
    )
    .await;
    assert_eq!(turn.status, StatusCode::OK, "{}", turn.body);
    assert!(turn.payload.unwrap().get("host_mcps").is_none());
}

/// data_policy が許さない接続では中継せず、その MCP は渡さない (Host の turn の `restricted` と同じく黙って外す)。
#[tokio::test]
async fn connections_that_do_not_allow_capabilities_never_relay() {
    for policy in [DataPolicy::TrainingAllowed, DataPolicy::Unknown] {
        for info in [
            relay_info(&["tool"]),
            kotoyose_server::child_hub::ChildHelloInfo {
                mcp: vec!["tool".into()],
                ..Default::default()
            },
        ] {
            let mut config = relay_config(&["tool", "docs"]);
            config.connections.get_mut("child").unwrap().data_policy = policy;
            let turn = child_turn(config, info, None, |_| "ok".into()).await;
            assert_eq!(turn.status, StatusCode::OK, "{policy:?}: {}", turn.body);
            let payload = turn.payload.unwrap();
            assert!(payload.get("host_mcps").is_none(), "{policy:?}: {payload}");
            assert_eq!(payload["preset"]["mcp_refs"], json!(["tool"]));
        }
    }
    // 検証 (stdio・不明な名前の 422) は data_policy に関わらず行う。
    let mut config = relay_config(&["ghost"]);
    config.connections.get_mut("child").unwrap().data_policy = DataPolicy::Unknown;
    let turn = child_turn(config, relay_info(&[]), None, |_| "ok".into()).await;
    assert_eq!(turn.status, StatusCode::UNPROCESSABLE_ENTITY);
}

/// 中継する MCP の `secret:` の解決値・ヘッダーの直接値・`kyh_` トークンは、Child の出力でも伏せる。
#[tokio::test]
async fn relayed_secrets_and_the_turn_token_are_redacted_from_a_child_turns_output() {
    let dir = tempfile::tempdir().unwrap();
    let store = kotoyose_storage::SecretStore::new(dir.path().join("secrets.json"), [7; 32]);
    store
        .set("mcp-token", "resolved-header-value", None)
        .unwrap();
    let mut config = relay_config(&["remote", "docs"]);
    // 中継する名前 `remote` (secret: を解決するヘッダー) と `docs` (直接値)。
    config.aliases.get_mut("remote").unwrap().mcps = vec!["remote".into(), "docs".into()];
    let turn = child_turn(config, relay_info(&[]), Some(store), |payload| {
        format!(
            "bare resolved-header-value, partial Bearer resolved-header-value, direct direct-header-value, token {}",
            payload["host_mcps"]["token"].as_str().unwrap()
        )
    })
    .await;
    assert_eq!(turn.status, StatusCode::OK, "{}", turn.body);
    let payload = turn.payload.unwrap();
    assert_eq!(payload["host_mcps"]["names"], json!(["remote", "docs"]));
    let token = payload["host_mcps"]["token"].as_str().unwrap();
    let output = turn.body.to_string();
    for secret in ["resolved-header-value", "direct-header-value", token] {
        assert!(!output.contains(secret), "{secret} leaked: {output}");
    }
    assert!(output.contains("[REDACTED]"), "{output}");
    assert!(!payload.to_string().contains("resolved-header-value"));
}

/// 出力から伏せるのは秘密の値だけ。公開の定型文のヘッダー (accept・content-type など) は伏せない。
#[tokio::test]
async fn boilerplate_header_values_of_a_relayed_mcp_are_not_redacted_from_output() {
    let mut config = relay_config(&["docs"]);
    config.mcps.insert(
        "docs".into(),
        serde_json::from_value(
            json!({"type":"http","url":"https://docs.invalid/mcp","headers":{
                "X-Api-Key":"direct-header-value",
                "Accept":"application/json, text/event-stream",
                "Content-Type":"application/json",
                "MCP-Protocol-Version":"2025-06-18",
                "User-Agent":"kotoyose-test-agent",
            }}),
        )
        .unwrap(),
    );
    let turn = child_turn(config, relay_info(&[]), None, |_| {
        "key direct-header-value, type application/json, accept application/json, text/event-stream, version 2025-06-18, agent kotoyose-test-agent".into()
    })
    .await;
    assert_eq!(turn.status, StatusCode::OK, "{}", turn.body);
    let output = turn.body.to_string();
    assert!(!output.contains("direct-header-value"), "{output}");
    for kept in [
        "application/json",
        "text/event-stream",
        "2025-06-18",
        "kotoyose-test-agent",
    ] {
        assert!(output.contains(kept), "{kept} was redacted: {output}");
    }
}
