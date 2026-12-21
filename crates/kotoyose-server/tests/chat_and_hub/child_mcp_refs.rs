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
        Some(kotoyose_server::child_hub::ChildHelloInfo::default()),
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
    // Host の設定に無い名前は、Child のポリシーにあるかもしれない。Host では引かず名前だけ送る。
    let (state, _) = state(config_with(&[], &["only-on-child"]), false);
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    state.child_hub.register_child("child", tx);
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
