use super::*;

#[tokio::test]
async fn child_probe_sends_runtime_status_command() {
    let conn: Connection = serde_json::from_value(json!({
        "driver": "acp", "provider": "agy-cli", "show_quota": false,
        "auth": {"kind": "subscription"}
    }))
    .unwrap();
    let state = AppState::new(
        Default::default(),
        None,
        kotoyose_storage::StoragePool::memory(),
        crate::AdminAuthConfig::new("admin", None),
        None,
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    state.child_hub.register_child("desktop", tx);
    let peer = async {
        let frame = rx.recv().await.unwrap();
        assert_eq!(frame.kind, "status");
        let check = kotoyose_runtime::login::status_check("antigravity").unwrap();
        assert_eq!(
            frame.payload,
            json!({
                "provider": "antigravity", "profile": "agy-cli", "command": check.argv
            })
        );
        state
            .child_hub
            .handle_incoming_frame(
                "desktop",
                kotoyose_protocol::Frame {
                    stream: frame.stream,
                    kind: "status_result".into(),
                    payload: json!({"state": kotoyose_protocol::LoginState::LoggedIn}),
                },
            )
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(child_probe(&state, &conn, "desktop"), peer);
    assert_eq!(result, json!({"auth":"ok","quota":[]}));
}

#[test]
fn canonical_auth_preserves_console_states() {
    for (input, expected) in [
        ("logged_in", "ok"),
        ("ok", "ok"),
        ("expiring", "expiring"),
        ("expired", "expired"),
        ("logged_out", "logged_out"),
        ("login_required", "login_required"),
        ("unknown", "unknown"),
        ("unrecognized", "unknown"),
    ] {
        assert_eq!(canonical_auth(&json!(input)), expected);
    }
}

fn bridge_config() -> ConfigV2 {
    ConfigV2::from_yaml_str(
        "version: 2
connections:
  ep: {driver: openai, provider: local-box, auth: {kind: local_llm, base_url: 'http://127.0.0.1:9/v1'}}
  nv:
    driver: openai
    provider: nvidia
    data_policy: training_allowed
    auth: {kind: api_key, base_url: 'https://example.invalid/v1', keys: [{name: a, secret: a}, {name: b, secret: b}]}
  ep-claude: {driver: claude, auth: {kind: bridge, connection: ep}}
  nv-claude: {driver: claude, auth: {kind: bridge, connection: nv}}
",
    )
    .unwrap()
}

fn memory_state() -> Arc<AppState> {
    AppState::new(
        Default::default(),
        None,
        kotoyose_storage::StoragePool::memory(),
        crate::AdminAuthConfig::new("admin", None),
        None,
    )
}

#[tokio::test]
async fn bridge_connection_reports_the_target_state() {
    let config = bridge_config();
    let state = memory_state();
    *state.config.write().await = config.clone();
    // 変換先 (local_llm) の状態が bridge の行にも出る。
    let row = view(
        &state,
        &config,
        "ep-claude",
        &config.connections["ep-claude"],
    )
    .await;
    assert_eq!(row["state"]["auth"], "ok");
    // 変換先のキーの表も bridge の行に出る。
    let row = view(
        &state,
        &config,
        "nv-claude",
        &config.connections["nv-claude"],
    )
    .await;
    assert_eq!(row["keys"].as_array().map(Vec::len), Some(2));
    // 変換先の認証失敗は bridge の行にも反映される。
    state
        .auth_failures
        .write()
        .await
        .insert("ep".into(), std::time::Instant::now());
    let row = view(
        &state,
        &config,
        "ep-claude",
        &config.connections["ep-claude"],
    )
    .await;
    assert_eq!(row["state"]["auth"], "login_required");
}

#[tokio::test]
async fn saved_bridge_returns_inherited_fields() {
    let config = bridge_config();
    let state = memory_state();
    let row = cached_view(
        &state,
        &config,
        "nv-claude",
        &config.connections["nv-claude"],
    )
    .await;
    assert_eq!(row["profile"], "nvidia");
    assert_eq!(row["data_policy"], "trains");
}

/// Dashboard に出さない接続でも、Chat が選んでいれば Child に残量を聞く。
#[tokio::test]
async fn selected_connection_reads_the_quota_it_hides_from_the_dashboard() {
    let state = memory_state();
    let mut config = ConfigV2::default();
    config.connections.insert(
        "claude-desktop".into(),
        serde_json::from_value(json!({
            "driver": "claude", "on": "child:desktop", "show_quota": false,
            "auth": {"kind": "subscription"}
        }))
        .unwrap(),
    );
    *state.config.write().await = config;
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    state.child_hub.register_child("desktop", tx);
    let first = cached_rows(&state, Some("claude-desktop")).await;
    assert_eq!(first["connections"][0]["state"]["checking"], true);
    let frame = rx.recv().await.unwrap();
    assert_eq!(frame.kind, "quota");
    state
        .child_hub
        .handle_incoming_frame(
            "desktop",
            kotoyose_protocol::Frame {
                stream: frame.stream,
                kind: "quota_result".into(),
                payload: json!({"auth": "ok", "quota": [{"label": "5h", "used_percent": 40}]}),
            },
        )
        .await
        .unwrap();
    let row = loop {
        let rows = cached_rows(&state, Some("claude-desktop")).await;
        if rows["connections"][0]["state"]["checking"] == false {
            break rows["connections"][0].clone();
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(row["state"]["quota"][0]["used_percent"], 40);
    assert_eq!(row["show_quota"], false, "the setting itself is unchanged");

    // ほかの画面の読み方では、今までどおり状態だけを聞く。
    cached_rows(&state, None).await;
    assert_eq!(rx.recv().await.unwrap().kind, "status");
}
