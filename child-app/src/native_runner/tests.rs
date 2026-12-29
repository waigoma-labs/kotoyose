use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn setup() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("host.json"),json!({"fingerprint":"ab".repeat(32),"address":"127.0.0.1:1","name":"host","host_cert_pem":""}).to_string()).unwrap();
    write_policy(home.path(), json!({}));
    home
}

fn write_policy(home: &Path, extra: Value) {
    let mut policy = json!({"workspace_roots":[home],"adapters":["claude","codex","fake-cli"],"mcp":{},"session_import_sources":["claude"]});
    policy
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    std::fs::write(home.join("policy.json"), policy.to_string()).unwrap();
}

fn turn(home: &Path) -> Value {
    json!({"route":{"driver":"claude","model":"m"},"cwd":home,"prompt":{"text":"hello"},"conversation_key":"c"})
}

#[test]
fn policy_refuses_provider_cwd_and_symlink_escape() {
    let home = setup();
    let outside = tempfile::tempdir().unwrap();
    let policy = policy(home.path()).unwrap();
    let mut payload = turn(home.path());
    payload["route"]["driver"] = json!("unknown");
    assert!(resolve_turn(home.path(), "host", &policy, &payload).is_err());
    payload["route"]["driver"] = json!("claude");
    payload["cwd"] = json!(outside.path());
    assert!(resolve_turn(home.path(), "host", &policy, &payload).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), home.path().join("escape")).unwrap();
        payload["cwd"] = json!(home.path().join("escape"));
        assert!(resolve_turn(home.path(), "host", &policy, &payload).is_err());
    }
    payload = turn(home.path());
    let mut denied = policy;
    denied.adapters.clear();
    assert!(resolve_turn(home.path(), "host", &denied, &payload).is_err());
}

fn cursor_status() -> StatusOperation {
    StatusOperation {
        argv: vec!["status".into(), "--format".into(), "json".into()],
        timeout_seconds: 2,
        signed_out_pattern: None,
        success_json_field: Some("isAuthenticated".into()),
        success_json_value: Some(json!(true)),
    }
}

#[test]
fn status_requires_exact_json_boolean_and_handles_signed_out() {
    let spec = cursor_status();
    for (value, expected) in [
        ("false", LoginState::LoggedOut),
        ("true", LoginState::LoggedIn),
        ("\"true\"", LoginState::LoggedOut),
        ("null", LoginState::LoggedOut),
    ] {
        assert_eq!(
            classify_status(
                true,
                format!("{{\"isAuthenticated\":{value}}}").as_bytes(),
                b"",
                &spec,
                StatusMode::Runner,
            )
            .unwrap(),
            expected
        );
    }
    assert_eq!(
        classify_status(
            false,
            b"{\"isAuthenticated\":true}",
            b"",
            &spec,
            StatusMode::Runner
        )
        .unwrap(),
        LoginState::LoggedOut
    );
    assert!(classify_status(true, b"not json", b"", &spec, StatusMode::Runner).is_err());
    let spec = StatusOperation {
        success_json_field: None,
        success_json_value: None,
        signed_out_pattern: Some("(?i)\\bnot authenticated\\b".into()),
        ..spec
    };
    assert_eq!(
        classify_status(true, b"", b"Not authenticated", &spec, StatusMode::Runner).unwrap(),
        LoginState::LoggedOut
    );
}

async fn next(events: &mut mpsc::Receiver<Event>) -> Frame {
    match tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("frame timeout")
        .expect("runner closed")
    {
        Event::Read(Ok(Some(frame))) => frame,
        _ => panic!("unexpected runner event"),
    }
}

async fn start(home: &Path) -> (Outbox, mpsc::Receiver<Event>, tokio::task::JoinHandle<()>) {
    let pipe = Outbox::default();
    let (sender, mut events) = mpsc::channel(64);
    let task = tokio::task::spawn_local(serve(
        home.to_owned(),
        pipe.clone(),
        sender,
        "ab".repeat(32),
        None,
        Arc::default(),
        Arc::default(),
    ));
    assert_eq!(next(&mut events).await.envelope.kind, "runner_ready");
    pipe.enable_data(true);
    (pipe, events, task)
}

async fn stop(pipe: Outbox, mut events: mpsc::Receiver<Event>, task: tokio::task::JoinHandle<()>) {
    assert!(pipe.priority(Frame::new(0, "runner_shutdown", json!({}))));
    assert_eq!(next(&mut events).await.envelope.kind, "runner_stopped");
    task.await.unwrap();
}

async fn http_server(hang: bool) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = vec![];
        let mut buffer = [0; 4096];
        let end = loop {
            let n = socket.read(&mut buffer).await.unwrap();
            assert!(n > 0);
            request.extend_from_slice(&buffer[..n]);
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                break end + 4;
            }
        };
        let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
        assert!(headers.starts_with("post /v1/chat/completions "));
        assert!(!headers.contains("authorization:"));
        let len: usize = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        while request.len() < end + len {
            let n = socket.read(&mut buffer).await.unwrap();
            assert!(n > 0);
            request.extend_from_slice(&buffer[..n]);
        }
        let body: Value = serde_json::from_slice(&request[end..end + len]).unwrap();
        assert_eq!(body["model"], "m");
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n").await.unwrap();
        if hang {
            let n = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
                .await
                .expect("request cancelled")
                .unwrap();
            assert_eq!(n, 0);
        } else {
            socket.write_all(b"data: [DONE]\n\n").await.unwrap();
        }
    });
    (url, task)
}

#[tokio::test]
async fn openai_streams_frames_and_cancellation_closes_http() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for hang in [false, true] {
                let home = setup();
                let (url, server) = http_server(hang).await;
                write_policy(
                    home.path(),
                    json!({"local_llm":{"local":{"url":url,"models":["m"]}}}),
                );
                let (pipe, mut events, task) = start(home.path()).await;
                let mut payload = turn(home.path());
                payload["route"]["driver"] = json!("openai.chat");
                payload["connection"] =
                    json!({"kind":"local_llm","local_llm":"local","provider":"openai_compat"});
                assert!(pipe.push(Frame::new(1, "turn_start", payload)));
                let delta = next(&mut events).await;
                assert_eq!(delta.envelope.kind, "delta");
                assert_eq!(delta.payload().unwrap()["text"], "hello");
                if hang {
                    assert!(pipe.priority(Frame::new(1, "turn_cancel", json!({}))));
                } else {
                    let result = next(&mut events).await;
                    assert_eq!(result.envelope.kind, "done");
                    assert_eq!(result.payload().unwrap()["text"], "hello");
                }
                assert_eq!(next(&mut events).await.envelope.kind, "runner_stream_done");
                server.await.unwrap();
                stop(pipe, events, task).await;
            }
        })
        .await;
}

#[tokio::test]
async fn rust_session_collection_redacts_every_string_and_rejects_source() {
    let home = setup();
    let user = tempfile::tempdir().unwrap();
    let root = user.path().join(".claude/projects/project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("session.jsonl"),concat!(
        "{\"type\":\"user\",\"sessionId\":\"sk-sessionsecret\",\"message\":{\"content\":\"hello sk-promptsecret\"}}\n",
        "{\"type\":\"assistant\",\"message\":{\"content\":\"Bearer responsesecret\",\"model\":\"sk-modelsecret\"}}\n"
    )).unwrap();
    let policy = policy(home.path()).unwrap();
    let (sender, mut events) = mpsc::channel(16);
    collect::run(
        &sender,
        3,
        &policy,
        &json!({"source_kind":"claude"}),
        user.path(),
    )
    .await
    .unwrap();
    let batch = next(&mut events).await;
    assert_eq!(batch.envelope.kind, "session_collect_batch");
    let raw = batch.payload().unwrap();
    assert_eq!(raw["turns"].as_array().unwrap().len(), 1);
    assert!(batch.body.contains("[REDACTED]"));
    for secret in [
        "sk-sessionsecret",
        "sk-promptsecret",
        "responsesecret",
        "sk-modelsecret",
    ] {
        assert!(!batch.body.contains(secret));
    }
    assert_eq!(
        next(&mut events).await.envelope.kind,
        "session_collect_done"
    );
    assert!(
        collect::run(
            &sender,
            4,
            &policy,
            &json!({"source_kind":"grok"}),
            user.path()
        )
        .await
        .is_err()
    );
    assert!(
        collect::run(&sender, 4, &policy, &json!({"max_files":-1}), user.path())
            .await
            .is_err()
    );
}

const EDITOR_BASE: i64 = 1_796_021_315_000;

fn editor_iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// Linux の既定の場所 (`~/.config/Cursor/...`) に、新しい順に `n3 n2 n1` の composer を持つ DB を作る。
fn editor_db(user: &Path) -> kotoyose_storage::testing::EditorDb {
    let dir = user.join(".config/Cursor/User/globalStorage");
    std::fs::create_dir_all(&dir).unwrap();
    let db = kotoyose_storage::testing::EditorDb::new(&dir, true);
    for (index, id) in ["n1", "n2", "n3"].into_iter().enumerate() {
        let created = EDITOR_BASE + index as i64 * 1_000_000;
        db.composer(id, json!({"createdAt":created,"lastUpdatedAt":created + 2_000,"modelConfig":{"modelName":"gpt-5.2"}}));
        db.header(id, created, Some(created + 2_000), id == "n3");
        db.bubble(
            id,
            "u",
            1,
            &format!("ask sk-{id}secret"),
            Some(&editor_iso(created + 1_000)),
            json!({}),
        );
        db.bubble(
            id,
            "a",
            2,
            &format!("reply {id}"),
            Some(&editor_iso(created + 2_000)),
            json!({}),
        );
    }
    db
}

async fn drain(events: &mut mpsc::Receiver<Event>) -> (Vec<Value>, Value) {
    let mut batches = vec![];
    loop {
        let frame = next(events).await;
        match frame.envelope.kind.as_str() {
            "session_collect_batch" => batches.push(frame.payload().unwrap()),
            "session_collect_done" => return (batches, frame.payload().unwrap()),
            other => panic!("unexpected frame {other}"),
        }
    }
}

// 既定の場所が Linux のもの。Windows と macOS の解決は kotoyose-storage の単体テストで確かめる。
#[cfg(target_os = "linux")]
#[tokio::test]
async fn cursor_editor_collection_sends_one_unit_per_composer_and_follows_policy() {
    let home = setup();
    write_policy(
        home.path(),
        json!({"session_import_sources":["cursor-editor"]}),
    );
    let user = tempfile::tempdir().unwrap();
    let _db = editor_db(user.path());
    let policy = policy(home.path()).unwrap();
    let (sender, mut events) = mpsc::channel(32);
    collect::run(
        &sender,
        3,
        &policy,
        &json!({"source_kind":"cursor-editor"}),
        user.path(),
    )
    .await
    .unwrap();
    let (batches, done) = drain(&mut events).await;
    // 新しい composer から送り、1 つにつき 1 バッチ。
    assert_eq!(batches.len(), 3);
    let ids: Vec<_> = batches
        .iter()
        .map(|b| b["turns"][0]["session_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, ["n3", "n2", "n1"]);
    for batch in &batches {
        assert_eq!(batch["source_kind"], "cursor-editor");
        assert_eq!(batch["windowed"], false);
        assert_eq!(batch["turns"][0]["source_kind"], "cursor");
        assert!(batch["file_mtime_ns"].as_u64().unwrap() > 0);
    }
    assert_eq!(batches[0]["turns"][0]["is_subagent"], true);
    assert_eq!(batches[1]["turns"][0]["is_subagent"], false);
    assert_eq!(batches[1]["turns"][0]["prompt"], "ask [REDACTED]");
    assert_eq!(batches[1]["turns"][0]["model"], "gpt-5.2");
    assert_eq!(
        (
            done["files_scanned"].clone(),
            done["turns_collected"].clone()
        ),
        (json!(3), json!(3))
    );
    assert_eq!(done["errors"], json!([]));

    // 範囲指定は windowed と、古い composer の読み飛ばし。
    let since = editor_iso(EDITOR_BASE + 1_500_000);
    collect::run(
        &sender,
        4,
        &policy,
        &json!({"source_kind":"cursor-editor","since":since}),
        user.path(),
    )
    .await
    .unwrap();
    let (batches, done) = drain(&mut events).await;
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0]["windowed"], true);
    assert_eq!(done["files_scanned"], 1);

    // 件数の上限は composer を数える。
    collect::run(&sender, 5, &policy, &json!({"max_files":2}), user.path())
        .await
        .unwrap();
    let (batches, done) = drain(&mut events).await;
    assert_eq!(
        (batches.len(), done["files_scanned"].clone()),
        (2, json!(2))
    );

    // 指紋が同じ composer は読み直さない。
    let key = format!(
        "sha256:{}",
        super::hash(
            format!(
                "{}#n3",
                user.path()
                    .join(".config/Cursor/User/globalStorage/state.vscdb")
                    .display()
            )
            .as_bytes()
        )
    );
    let nanos = (EDITOR_BASE + 2_000_000 + 2_000) as u64 * 1_000_000;
    let known = json!({key: [nanos, 2]});
    collect::run(
        &sender,
        6,
        &policy,
        &json!({"known_files":known}),
        user.path(),
    )
    .await
    .unwrap();
    let (batches, done) = drain(&mut events).await;
    assert_eq!(batches.len(), 2);
    assert_eq!(done["files_skipped_unchanged"], 1);

    // cursor (CLI) だけを許可した child は、エディタを収集できない。
    write_policy(home.path(), json!({"session_import_sources":["cursor"]}));
    let cli_only = self::policy(home.path()).unwrap();
    assert!(
        collect::run(
            &sender,
            7,
            &cli_only,
            &json!({"source_kind":"cursor-editor"}),
            user.path()
        )
        .await
        .is_err()
    );
    // "all" に含まれる。DB が無い home では何も送らず、エラーにもしない。
    write_policy(home.path(), json!({"session_import_sources":["all"]}));
    let all = self::policy(home.path()).unwrap();
    let empty = tempfile::tempdir().unwrap();
    collect::run(
        &sender,
        8,
        &all,
        &json!({"source_kind":"cursor-editor"}),
        empty.path(),
    )
    .await
    .unwrap();
    let (batches, done) = drain(&mut events).await;
    assert!(batches.is_empty());
    assert_eq!(done["errors"], json!([]));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_oversized_turn_is_truncated_or_skipped_without_aborting_the_collection() {
    let home = setup();
    write_policy(
        home.path(),
        json!({"session_import_sources":["cursor-editor"]}),
    );
    let user = tempfile::tempdir().unwrap();
    let dir = user.path().join(".config/Cursor/User/globalStorage");
    std::fs::create_dir_all(&dir).unwrap();
    let db = kotoyose_storage::testing::EditorDb::new(&dir, true);
    db.composer(
        "big",
        json!({"createdAt":EDITOR_BASE,"lastUpdatedAt":EDITOR_BASE + 9_000}),
    );
    db.header("big", EDITOR_BASE, Some(EDITOR_BASE + 9_000), false);
    let t = |ms: i64| Some(editor_iso(EDITOR_BASE + ms));
    db.bubble("big", "b1", 1, "small", t(1_000).as_deref(), json!({}));
    db.bubble("big", "b2", 2, "fine", t(2_000).as_deref(), json!({}));
    db.bubble(
        "big",
        "b3",
        1,
        "huge answer",
        t(3_000).as_deref(),
        json!({}),
    );
    db.bubble(
        "big",
        "b4",
        2,
        &"é".repeat(400_000),
        t(4_000).as_deref(),
        json!({}),
    );
    db.bubble(
        "big",
        "b5",
        1,
        &"p".repeat(300_000),
        t(5_000).as_deref(),
        json!({}),
    );
    db.bubble("big", "b6", 2, "unseen", t(6_000).as_deref(), json!({}));
    db.bubble("big", "b7", 1, "after", t(7_000).as_deref(), json!({}));
    let policy = policy(home.path()).unwrap();
    let (sender, mut events) = mpsc::channel(32);
    collect::run(
        &sender,
        3,
        &policy,
        &json!({"source_kind":"cursor-editor"}),
        user.path(),
    )
    .await
    .unwrap();
    let (batches, done) = drain(&mut events).await;
    let turns: Vec<&Value> = batches
        .iter()
        .flat_map(|b| b["turns"].as_array().unwrap())
        .collect();
    let prompts: Vec<_> = turns
        .iter()
        .map(|t| t["prompt"].as_str().unwrap().len())
        .collect();
    // 小さい 2 つと、切り詰めた 1 つ。prompt が収まらない turn だけが飛ばされる。
    assert_eq!(turns.len(), 3, "{prompts:?}");
    assert_eq!(turns[0]["truncated"], false);
    assert_eq!(turns[1]["truncated"], true);
    assert!(serde_json::to_vec(turns[1]).unwrap().len() < 128 * 1024);
    assert_eq!(turns[2]["prompt"], "after");
    assert_eq!(done["truncations_count"], 1);
    assert_eq!(done["errors"].as_array().unwrap().len(), 1);
    assert!(
        done["errors"][0]
            .as_str()
            .unwrap()
            .contains("turn too large")
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn known_units_do_not_use_up_max_files_so_repeated_collects_reach_older_history() {
    let home = setup();
    write_policy(
        home.path(),
        json!({"session_import_sources":["cursor-editor"]}),
    );
    let user = tempfile::tempdir().unwrap();
    let db = editor_db(user.path());
    // 更新から間もない composer は読まず、残りとして数える。
    let now = chrono::Utc::now().timestamp_millis();
    db.composer(
        "live",
        json!({"createdAt":now - 20_000,"lastUpdatedAt":now - 5_000}),
    );
    db.header("live", now - 20_000, Some(now - 5_000), false);
    db.bubble(
        "live",
        "u",
        1,
        "typing",
        Some(&editor_iso(now - 6_000)),
        json!({}),
    );
    let policy = policy(home.path()).unwrap();
    let (sender, mut events) = mpsc::channel(32);
    let mut known = json!({});
    let mut seen = vec![];
    let mut lefts = vec![];
    for round in 0..4_u32 {
        let body = json!({"source_kind":"cursor-editor","max_files":1,"known_files":known});
        collect::run(&sender, 10 + round, &policy, &body, user.path())
            .await
            .unwrap();
        let (batches, done) = drain(&mut events).await;
        lefts.push(done["files_remaining"].as_u64().unwrap());
        for batch in &batches {
            seen.push(batch["turns"][0]["session_id"].as_str().unwrap().to_owned());
            // host と同じ短い形で記録する。
            let hash = batch["source_path_hash"].as_str().unwrap();
            known[&hash[7..23]] = json!([batch["file_mtime_ns"], batch["file_size"]]);
        }
    }
    // 新しい順に 1 件ずつ。最後は、生成中の 1 件だけが残る。
    assert_eq!(seen, ["n3", "n2", "n1"]);
    assert_eq!(lefts, [3, 2, 1, 1]);
}

fn approved_cli(home: &Path, bytes: &[u8]) -> String {
    approved_cli_at(home, bytes, "read", false)
}

/// `write` なら write 用の引数も宣言する (`mcp` / `write` の turn を試すため)。unix では `capability` を上限に承認する。
fn approved_cli_at(home: &Path, bytes: &[u8], unix_capability: &str, write: bool) -> String {
    let capability = if cfg!(windows) {
        "unrestricted"
    } else {
        unix_capability
    };
    let mut document = json!({
        "schema":"kotoyose.provider-data/1",
        "identity":{"id":"fake-cli","profile_id":"fake-cli","display_name":"Fake CLI","publisher":"Test"},
        "driver":{"id":"cli.acp","contract_version":1},
        "platforms":{crate::declarations::platform_key():{
            "max_capability":capability,
            "install":{"version":"1.0.0","urls":["https://example.com/fake"],"sha256":hash(bytes),"format":"raw",
                "binary":if cfg!(windows) { "fake-cli.exe" } else { "fake-cli" }},
        }},
        "connection_kinds":["subscription"],
        "network":{"download_hosts":["example.com"],"login_hosts":[],"runtime_hosts":[]},
        "operations":{"login":{"argv":["login"],"timeout_seconds":30},"status":{"argv":["status","--format","json"],"timeout_seconds":15}},
        "acp":{"argv":["acp","--model","{model}"],"placeholders":["model"]},
    });
    if cfg!(windows) {
        document["acp"]["unrestricted_argv"] = document["acp"]["argv"].clone();
    }
    if write {
        document["acp"]["write_argv"] = json!([
            "--sandbox",
            "strict",
            "--no-subagents",
            "--disable-web-search",
            "agent",
            "--no-leader",
            "--model",
            "{model}",
            "stdio"
        ]);
    }
    let document = document.to_string();
    let sha = hash(document.as_bytes());
    declarations::store(
        home,
        &json!({"offers":[{"id":"fake-cli","sha256":sha,"document":document}]}),
    )
    .unwrap();
    declarations::approve(home, "fake-cli", &sha, capability, cfg!(windows)).unwrap();
    install_artifact(home, &"ab".repeat(32), "fake-cli", &sha, bytes).unwrap();
    sha
}

#[cfg(unix)]
#[tokio::test]
async fn managed_acp_streams_and_sends_cancel_without_python() {
    tokio::task::LocalSet::new().run_until(async {
        for hang in [false,true] {
            let home=setup();
            let marker=home.path().join("cancelled");
            let ending=if hang {format!("IFS= read -r cancel\nprintf '%s' \"$cancel\" > '{}.tmp'\nmv '{}.tmp' '{}'\n",marker.display(),marker.display(),marker.display())} else {"printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":4,\"result\":{\"stopReason\":\"end_turn\"}}'\n".into()};
            let script=format!(r#"#!/bin/sh
IFS= read -r init
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1}}}}'
IFS= read -r new
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s","models":{{"availableModels":[{{"modelId":"m"}}]}}}}}}'
IFS= read -r model
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{}}}}'
IFS= read -r prompt
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"native"}}}}}}}}'
{ending}"#);
            let sha=approved_cli(home.path(),script.as_bytes());
            let (pipe,mut events,task)=start(home.path()).await;
            let mut payload=turn(home.path()); payload["route"]=json!({"driver":"cli.acp","profile":"fake-cli","model":"m"}); payload["declaration_sha256"]=json!(sha);
            assert!(pipe.push(Frame::new(2,"turn",payload)));
            let delta=next(&mut events).await; assert_eq!(delta.envelope.kind,"delta","{}",delta.body); assert_eq!(delta.payload().unwrap()["text"],"native");
            if hang {pipe.priority(Frame::new(2,"cancel",json!({})));} else {assert_eq!(next(&mut events).await.envelope.kind,"result");}
            assert_eq!(next(&mut events).await.envelope.kind,"runner_stream_done");
            if hang {
                tokio::time::timeout(Duration::from_secs(3),async {while !marker.exists() {tokio::time::sleep(Duration::from_millis(10)).await;}}).await.unwrap();
                assert!(std::fs::read_to_string(&marker).unwrap().contains("session/cancel"));
            }
            stop(pipe,events,task).await;
        }
    }).await;
}

#[cfg(unix)]
#[tokio::test]
async fn declared_cursor_status_runs_pinned_command_and_rejects_tampering() {
    let home = setup();
    let marker = home.path().join("logged-in");
    let script = format!(
        "#!/bin/sh\ntest \"$*\" = 'status --format json' || exit 2\nif test -e '{}'; then printf '%s' '{{\"isAuthenticated\":true}}'; else printf '%s' '{{\"isAuthenticated\":false}}'; fi\n",
        marker.display()
    );
    let sha = approved_cli(home.path(), script.as_bytes());
    let policy = policy(home.path()).unwrap();
    let payload = json!({"provider":"fake-cli","command":["status","--format","json"],"declaration_sha256":sha});
    let (command, spec) = resolve_status(home.path(), &"ab".repeat(32), &policy, &payload).unwrap();
    assert_eq!(
        status(&command, &spec).await.unwrap(),
        LoginState::LoggedOut
    );
    std::fs::write(marker, "").unwrap();
    assert_eq!(status(&command, &spec).await.unwrap(), LoginState::LoggedIn);
    let mut invalid = payload.clone();
    invalid["command"] = json!(["arbitrary"]);
    assert!(resolve_status(home.path(), &"ab".repeat(32), &policy, &invalid).is_err());
    invalid = payload;
    invalid["declaration_sha256"] = json!("00".repeat(32));
    assert!(resolve_status(home.path(), &"ab".repeat(32), &policy, &invalid).is_err());
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&command[0], std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(&command[0], "corrupt").unwrap();
    invalid["declaration_sha256"] = json!(sha);
    assert!(resolve_status(home.path(), &"ab".repeat(32), &policy, &invalid).is_err());
}

#[tokio::test]
async fn native_hello_and_runner_work_without_a_python_bundle() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let home = setup();
            let hello = crate::link::hello_frame(
                home.path(),
                crate::delegation_relay::Availability::Available,
            )
            .await
            .unwrap();
            let payload = hello.payload().unwrap();
            assert_eq!(payload["version"], env!("CARGO_PKG_VERSION"));
            assert_eq!(payload["platform"], crate::declarations::platform_key());
            assert_eq!(payload["build_id"], crate::update::build_id());
            for feature in [
                "codex-turns",
                "login-status",
                "cli-login/1",
                "provider-data/1",
                "provider-data-official/1",
                "workspace-policy/1",
                "session-collect/1",
                "local-llm/1",
                "skill-folders/1",
                "skill-cache/1",
                "home-folders/1",
                kotoyose_protocol::delegation_relay::FEATURE,
                kotoyose_protocol::HOST_MCP_RELAY_FEATURE,
            ] {
                assert!(
                    payload["features"]
                        .as_array()
                        .unwrap()
                        .contains(&json!(feature))
                );
            }
            assert_eq!(payload["session_import_sources"], json!(["claude"]));
            let unavailable = crate::link::hello_frame(
                home.path(),
                crate::delegation_relay::Availability::Unavailable,
            )
            .await
            .unwrap()
            .payload()
            .unwrap();
            // 口が立っていなければ、どちらの中継も出さない。
            for feature in [
                kotoyose_protocol::delegation_relay::FEATURE,
                kotoyose_protocol::HOST_MCP_RELAY_FEATURE,
            ] {
                assert!(
                    !unavailable["features"]
                        .as_array()
                        .unwrap()
                        .contains(&json!(feature))
                );
            }
            // 旧い承認の送信 (`mcp_approvals`) はもう出さない。
            assert!(payload.get("mcp_approvals").is_none());
            std::fs::write(
                home.path().join("app.json"),
                r#"{"delegation_relay":false}"#,
            )
            .unwrap();
            let disabled = crate::link::hello_frame(
                home.path(),
                crate::delegation_relay::Availability::Available,
            )
            .await
            .unwrap()
            .payload()
            .unwrap();
            // 委譲の設定が false でも、口が立っていれば Host MCP の中継は出す。
            assert!(
                !disabled["features"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(kotoyose_protocol::delegation_relay::FEATURE))
            );
            assert!(
                disabled["features"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(kotoyose_protocol::HOST_MCP_RELAY_FEATURE))
            );
            let pipe = Outbox::default();
            let mut runner = crate::runner::Runner::start(
                home.path(),
                None,
                &pipe,
                false,
                &"ab".repeat(32),
                Arc::default(),
                Arc::default(),
            )
            .unwrap();
            let ready = next(&mut runner.events).await;
            runner.ready(&ready, &pipe).unwrap();
            let mut payload = turn(home.path());
            payload["route"]["driver"] = json!("disallowed");
            pipe.push(Frame::new(4, "turn", payload));
            assert_eq!(next(&mut runner.events).await.envelope.kind, "error");
            assert_eq!(
                next(&mut runner.events).await.envelope.kind,
                "runner_stream_done"
            );
            runner
                .shutdown(&pipe, tokio::time::Instant::now(), "idle")
                .unwrap();
            let stopped = next(&mut runner.events).await;
            runner.stopped(&stopped).unwrap();
            runner.close("idle").await.unwrap();
        })
        .await;
}

#[test]
fn local_llm_needs_no_filesystem_root_but_limits_models_and_cwd() {
    let home = setup();
    write_policy(
        home.path(),
        json!({"workspace_roots":[],"local_llm":{"local":{"url":"http://127.0.0.1:11434/v1","models":["m"]}}}),
    );
    let policy = policy(home.path()).unwrap();
    let payload = json!({"route":{"driver":"openai.chat","model":"m"},"connection":{"local_llm":"local"},"prompt":{"text":"hello"}});
    let (_, request) = resolve_turn(home.path(), "host", &policy, &payload).unwrap();
    assert!(request.cwd.is_none());
    let mut invalid = payload.clone();
    invalid["route"]["model"] = json!("unapproved");
    assert!(resolve_turn(home.path(), "host", &policy, &invalid).is_err());
    invalid = payload;
    invalid["cwd"] = json!(home.path());
    assert!(resolve_turn(home.path(), "host", &policy, &invalid).is_err());
}

#[test]
fn legacy_and_native_prompts_resolve_with_legacy_driver_names() {
    let home = setup();
    let policy = policy(home.path()).unwrap();
    for driver in ["claude.agent-sdk", "codex.app-server"] {
        for prompt in [
            json!({"text":"hello"}),
            json!({"messages":[{"role":"user","content":"hello"}]}),
            json!({"parts":[{"type":"text","text":"hello"},{"type":"image","url":"https://example.com/image.png"}]}),
        ] {
            let payload = json!({"route":{"driver":driver,"model":"m"},"prompt":prompt,"prompts":["system one","system two"],"cwd":home.path()});
            let (_, request) = resolve_turn(home.path(), "host", &policy, &payload).unwrap();
            assert_eq!(request.messages.len(), 1);
            assert_eq!(
                request.system_prompt.as_deref(),
                Some("system one\n\nsystem two")
            );
        }
    }
}

#[test]
fn skill_folders_turn_uses_child_local_skill_paths() {
    let home = setup();
    let policy = policy(home.path()).unwrap();
    let payload = json!({
        "route":{"driver":"claude.agent-sdk","model":"m"},
        "prompt":{"text":"hello"},
        "cwd":home.path(),
        "skills_mode":"index",
        "skill_folders":[{"name":"demo","description":"Demo skill","files":{"SKILL.md":"body"}}]
    });
    let result = resolve_turn(home.path(), "host", &policy, &payload);
    let cache = instructions::skill_cache_dir(home.path());
    let system = result.as_ref().map(|(_, r)| r.system_prompt.clone());
    // read_dir の順序は FS 依存で、GC 用の `.gc` 等の管理エントリも並ぶ。内容ハッシュの
    // ディレクトリだけを選ぶ。
    let dir = std::fs::read_dir(&cache)
        .ok()
        .and_then(|entries| {
            entries
                .map(|e| e.unwrap())
                .find(|e| !e.file_name().to_string_lossy().starts_with('.'))
        })
        .map(|e| e.path().join("demo"));
    let _ = kotoyose_runtime::skills::remove_cache(&cache);
    let dir = dir.unwrap();
    assert!(dir.starts_with(home.path()));
    assert_eq!(
        system.unwrap().as_deref(),
        Some(
            format!(
                "{}\n- demo: Demo skill — {}",
                kotoyose_runtime::skills::INDEX_HEADER,
                dir.join("SKILL.md").display()
            )
            .as_str()
        )
    );
}

#[test]
fn turn_accepts_v1_route_model_and_effort_with_legacy_fallbacks() {
    let home = setup();
    let policy = policy(home.path()).unwrap();
    for (preset, expected_model, expected_effort) in [
        (json!({"effort":"high"}), "m", "high"),
        (
            json!({"model":"legacy","reasoning_effort":"low","effort":"high"}),
            "m",
            "high",
        ),
        (
            json!({"model":"legacy","reasoning_effort":"low"}),
            "legacy",
            "low",
        ),
    ] {
        let mut payload = turn(home.path());
        payload["preset"] = preset;
        if expected_model == "legacy" {
            payload["route"].as_object_mut().unwrap().remove("model");
        }
        let (_, request) = resolve_turn(home.path(), "host", &policy, &payload).unwrap();
        assert_eq!(request.model, expected_model);
        assert_eq!(request.reasoning_effort.as_deref(), Some(expected_effort));
    }
}

#[test]
fn windows_cli_candidates_cover_default_install_locations_in_order() {
    let found = cli_binary::windows_candidates("codex", |key| Some(format!("root-{key}").into()));
    let expected = [
        ["root-USERPROFILE", ".local", "bin", "codex.exe"].as_slice(),
        &["root-APPDATA", "npm", "codex.cmd"],
        &["root-APPDATA", "npm", "codex.exe"],
        &["root-LOCALAPPDATA", "Programs", "codex", "codex.exe"],
        &[
            "root-LOCALAPPDATA",
            "Microsoft",
            "WinGet",
            "Links",
            "codex.exe",
        ],
        &["root-USERPROFILE", ".cargo", "bin", "codex.exe"],
        &[
            "root-LOCALAPPDATA",
            "Programs",
            "OpenAI",
            "Codex",
            "bin",
            "codex.exe",
        ],
        &[
            "root-USERPROFILE",
            ".codex",
            "packages",
            "standalone",
            "current",
            "bin",
            "codex.exe",
        ],
    ]
    .map(|parts| parts.iter().collect::<PathBuf>());
    assert_eq!(found, expected);
    // 未設定や空の環境変数から相対パスの候補を作らない。
    assert!(cli_binary::windows_candidates("codex", |_| None).is_empty());
    assert!(cli_binary::windows_candidates("codex", |_| Some("".into())).is_empty());
}

#[test]
fn windows_workspace_boundaries_and_account_environment() {
    assert!(windows::contains(r"D:\Work", r"d:\WORK\project"));
    assert!(windows::contains(r"D:\Work", "d:/work"));
    assert!(!windows::contains(r"D:\Work", r"D:\Workspace"));
    assert!(!windows::contains(r"D:\Work", r"C:\Work"));
    let env = [
        ("USERPROFILE", r"C:\Users\User"),
        ("HOME", r"C:\other"),
        ("LOCALAPPDATA", r"C:\Users\User\AppData\Local"),
        ("GROK_HOME", r"D:\grok"),
        ("CURSOR_CONFIG_DIR", r"D:\cursor"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect();
    let env = windows::acp_data_env(env);
    for key in [
        "USERPROFILE",
        "LOCALAPPDATA",
        "GROK_HOME",
        "CURSOR_CONFIG_DIR",
    ] {
        assert!(env.contains_key(std::ffi::OsStr::new(key)));
    }
    assert_eq!(
        env[std::ffi::OsStr::new("HOME")],
        env[std::ffi::OsStr::new("USERPROFILE")]
    );
}

#[test]
fn windows_native_features_include_update_and_unrestricted() {
    let features = features("windows-x64", true);
    for expected in [
        "app-update/1",
        "provider-data/1",
        "provider-data-official/1",
        "provider-data-unrestricted/1",
        "codex-turns",
        "login-status",
        "workspace-policy/1",
        "session-collect/1",
        "local-llm/1",
        "skill-folders/1",
        "skill-cache/1",
        "home-folders/1",
        "question-answers/1",
    ] {
        assert!(features.contains(&expected));
    }
    assert!(!super::features("linux-x64", true).contains(&"provider-data-unrestricted/1"));
}

#[test]
fn bundled_windows_declarations_offer_explicit_unrestricted_acp() {
    let rows = kotoyose_protocol::bundled_declarations();
    for id in ["grok-build", "cursor-cli", "agy-cli"] {
        let row = rows.iter().find(|row| row.id == id).unwrap();
        let pin = row
            .platforms
            .iter()
            .find(|pin| pin.os == "windows" && pin.arch == "x64")
            .unwrap();
        assert_eq!(
            pin.max_capability,
            kotoyose_protocol::Capability::Unrestricted
        );
        assert!(row.acp.as_ref().unwrap().unrestricted_argv.is_some());
    }
}

#[cfg(windows)]
#[tokio::test]
async fn approved_windows_providers_are_advertised_in_hello() {
    let home = setup();
    write_policy(
        home.path(),
        json!({"adapters":["claude.agent-sdk","codex.app-server","grok-build","cursor-cli","agy-cli"]}),
    );
    for mut row in kotoyose_protocol::bundled_declarations()
        .into_iter()
        .filter(|row| row.driver == kotoyose_protocol::DataDriver::CliAcp)
    {
        let bytes = b"test executable";
        let mut document: Value = serde_json::from_str(&row.document).unwrap();
        document["platforms"]["windows-x64"]["install"] = json!({"version":row.version,"urls":["https://example.com/tool.exe"],"sha256":hash(bytes),"format":"raw","binary":"tool.exe"});
        document["network"]["download_hosts"]
            .as_array_mut()
            .unwrap()
            .push(json!("example.com"));
        row = parse_declaration(document.to_string().as_bytes()).unwrap();
        declarations::store(
            home.path(),
            &json!({"offers":[{"id":row.id,"sha256":row.sha256,"document":row.document}]}),
        )
        .unwrap();
        assert!(
            declarations::approve(home.path(), &row.id, &row.sha256, "unrestricted", false)
                .is_err()
        );
        declarations::approve(home.path(), &row.id, &row.sha256, "unrestricted", true).unwrap();
        install_artifact(home.path(), &"ab".repeat(32), &row.id, &row.sha256, bytes).unwrap();
    }
    let hello = crate::link::hello_frame(
        home.path(),
        crate::delegation_relay::Availability::Available,
    )
    .await
    .unwrap()
    .payload()
    .unwrap();
    let providers = hello["providers"].as_array().unwrap();
    for id in ["grok-build", "cursor-cli", "agy-cli"] {
        assert!(hello["adapters"].as_array().unwrap().contains(&json!(id)));
        assert!(
            providers
                .iter()
                .any(|provider| provider["provider"] == id
                    && provider["capability"] == "unrestricted")
        );
    }
}

#[tokio::test]
async fn declaration_store_preview_and_legacy_install_are_advertised() {
    let home = setup();
    let bytes = b"test binary";
    approved_cli(home.path(), bytes);
    let row = approved_declaration(home.path(), &"ab".repeat(32), "fake-cli", None).unwrap();
    let pin = row.platforms[0].install.as_ref().unwrap();
    let current = artifact_root(home.path())
        .join(&row.id)
        .join(&pin.version)
        .join(&pin.sha256);
    let legacy = home
        .path()
        .join("tools/provider-data")
        .join(&row.profile_id)
        .join(&pin.sha256);
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::rename(current, &legacy).unwrap();
    let manifest_path = legacy.join("manifest.json");
    let mut manifest: Value = state::read_json(&manifest_path).unwrap();
    manifest["artifact"] = json!(format!("sha256:{}", pin.sha256));
    std::fs::write(manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let preview = declarations::preview(home.path()).unwrap();
    assert_eq!(preview["offers"][0]["installed"], true);
    assert_eq!(preview["offers"][0]["status"], "approved");
    assert_eq!(
        declarations::advertised(home.path())[0]["provider"],
        "fake-cli"
    );
    let hello = crate::link::hello_frame(
        home.path(),
        crate::delegation_relay::Availability::Available,
    )
    .await
    .unwrap()
    .payload()
    .unwrap();
    assert!(
        hello["adapters"]
            .as_array()
            .unwrap()
            .contains(&json!("fake-cli"))
    );
    assert_eq!(hello["providers"][0]["provider"], "fake-cli");
}

#[test]
fn declaration_preview_matches_bundled_provider_cards() {
    let home = setup();
    let rows = kotoyose_protocol::bundled_declarations();
    let payload = json!({"offers": rows.iter().map(|row| json!({
        "id":row.id, "sha256":row.sha256, "document":row.document
    })).collect::<Vec<_>>()});
    declarations::store(home.path(), &payload).unwrap();
    let preview = declarations::preview(home.path()).unwrap();
    for row in rows {
        let offer = preview["offers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|offer| offer["id"] == row.id)
            .unwrap();
        assert_eq!(offer["profile_id"], row.profile_id);
        assert_eq!(offer["display_name"], row.display_name);
        assert_eq!(offer["status"], "pending");
        let supported = row
            .platforms
            .iter()
            .any(|pin| format!("{}-{}", pin.os, pin.arch) == crate::declarations::platform_key());
        assert_eq!(!offer["capability"].is_null(), supported);
    }
}

#[cfg(windows)]
#[test]
fn declaration_preview_and_store_heal_legacy_directory_acls() {
    let home = setup();
    approved_cli(home.path(), b"test binary");
    let root = home.path().join("provider-declarations");
    let approved = root.join("approved");
    let offered = root.join("offered.json");
    let payload: Value = state::read_json(&offered).unwrap();
    for preview_first in [true, false] {
        state::protect_secret(&root).unwrap();
        state::protect_secret(&approved).unwrap();
        let mut permissions = std::fs::metadata(&offered).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&offered, permissions).unwrap();
        if preview_first {
            let preview = declarations::preview(home.path()).unwrap();
            assert_eq!(preview["offers"][0]["status"], "approved");
            std::fs::write(approved.join("probe.json"), b"{}").unwrap();
            std::fs::remove_file(approved.join("probe.json")).unwrap();
        }
        declarations::store(home.path(), &payload).unwrap();
        assert_eq!(
            declarations::preview(home.path()).unwrap()["offers"][0]["status"],
            "approved"
        );
        std::fs::write(root.join("probe.json"), b"{}").unwrap();
        std::fs::remove_file(root.join("probe.json")).unwrap();
    }
}

#[test]
fn quota_requires_pinned_command_and_allowed_adapter() {
    let home = setup();
    let mut policy = policy(home.path()).unwrap();
    let mut payload = json!({"provider":"claude","command":kotoyose_runtime::quota::pinned_quota_command("claude")});
    let req = resolve_quota(home.path(), "host", &policy, &payload).unwrap();
    assert_eq!(req.provider, "claude");
    assert!(req.fetch_quota);
    payload["command"] = json!(["arbitrary"]);
    assert!(resolve_quota(home.path(), "host", &policy, &payload).is_err());
    payload.as_object_mut().unwrap().remove("command");
    assert!(resolve_quota(home.path(), "host", &policy, &payload).is_err());
    payload["command"] = json!(kotoyose_runtime::quota::pinned_quota_command("claude"));
    policy.adapters.clear();
    assert!(resolve_quota(home.path(), "host", &policy, &payload).is_err());
    payload["provider"] = json!("cursor");
    assert!(resolve_quota(home.path(), "host", &policy, &payload).is_err());
}

#[path = "installer_tests.rs"]
mod installer_tests;

/// 設定画面が保存する形 (`type` が無いもの、`description` が `null` のもの) のまま、turn に渡る。
#[test]
fn mcps_saved_by_the_settings_page_reach_the_turn() {
    use kotoyose_domain::McpServer;
    let home = setup();
    let body = json!({
        "old": {"command":"node","description":null,"args":["tool.js"],"env":{}},
        "new": {"type":"stdio","command":"node","description":"Tool","args":[],"env":{}},
        "ue": {"type":"http","url":"http://localhost:8000/mcp","headers":{},"description":null},
    });
    let mut saving = policy(home.path()).unwrap();
    saving.mcp = serde_json::from_value(body).unwrap();
    let (raw, _) = crate::policy::validate(home.path(), saving, vec!["fake-cli".into()]).unwrap();
    std::fs::write(home.path().join("policy.json"), raw).unwrap();

    let policy = policy(home.path()).unwrap();
    let mut payload = turn(home.path());
    payload["preset"]["mcp_refs"] = json!(["child:old", "new", "child:ue"]);
    let (_, request) = resolve_turn(home.path(), "host", &policy, &payload).unwrap();
    assert!(matches!(&request.mcps["old"], McpServer::Stdio { command, .. } if command == "node"));
    assert!(matches!(request.mcps["new"], McpServer::Stdio { .. }));
    assert!(
        matches!(&request.mcps["ue"], McpServer::Http { url, .. } if url == "http://localhost:8000/mcp")
    );

    payload["preset"]["mcp_refs"] = json!(["child:gone"]);
    let error = resolve_turn(home.path(), "host", &policy, &payload)
        .map(|_| ())
        .unwrap_err()
        .to_string();
    assert!(error.contains("no MCP named 'gone'"), "{error}");
}

#[test]
fn resolve_turn_skips_reserved_policy_mcp_for_delegation() {
    let home = setup();
    write_policy(
        home.path(),
        json!({"mcp":{"kotoyose":{"type":"stdio","command":"fixture","args":[]}}}),
    );
    let policy = policy(home.path()).unwrap();
    let mut payload = turn(home.path());
    payload["preset"]["mcp_refs"] = json!(["child:kotoyose"]);
    let (_, ordinary) = resolve_turn(home.path(), "host", &policy, &payload).unwrap();
    assert!(ordinary.mcps.contains_key("kotoyose"));
    payload["delegation"] = json!({"token":"kyd_fixture"});
    let (_, relayed) = resolve_turn(home.path(), "host", &policy, &payload).unwrap();
    assert!(relayed.mcps.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn execute_registers_and_injects_relay_only_when_enabled() {
    let listener = crate::delegation_relay::Listener::start().await.unwrap();
    for setting in ["{}", r#"{"delegation_relay":false}"#] {
        let home = setup();
        std::fs::write(home.path().join("app.json"), setting).unwrap();
        let marker = home.path().join("session-new");
        let script = format!(
            r#"#!/bin/sh
IFS= read -r init
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"mcpCapabilities":{{"http":true}}}}}}}}'
IFS= read -r new
printf '%s' "$new" > '{}.tmp'
mv '{}.tmp' '{}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s","models":{{"availableModels":[{{"modelId":"m"}}]}}}}}}'
IFS= read -r model
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{}}}}'
IFS= read -r prompt
sleep 30
"#,
            marker.display(),
            marker.display(),
            marker.display()
        );
        let sha = approved_cli(home.path(), script.as_bytes());
        let mut payload = turn(home.path());
        payload["route"] = json!({"driver":"cli.acp","profile":"fake-cli","model":"m"});
        payload["declaration_sha256"] = json!(sha);
        payload["delegation"] = json!({"token":"kyd_fixture"});
        let frame = Frame::new(2, "turn", payload);
        let mut connection = listener.connect();
        let link = connection.link.clone();
        let (sender, _events) = mpsc::channel(4);
        let (_input, inputs) = mpsc::channel(4);
        let fingerprint = "ab".repeat(32);
        let auth_failures = AuthFailures::default();
        let work = execute(
            home.path(),
            &fingerprint,
            &frame,
            &sender,
            Arc::new(ApprovalRegistry::default()),
            Arc::new(RuntimeDispatcher::default()),
            Arc::new(skill_cache::Transfers::default()),
            inputs,
            Some(&link),
            &auth_failures,
            Arc::default(),
        );
        let mut work = Box::pin(work);
        tokio::select! {
            result = &mut work => panic!("turn stopped before launching ACP: {result:?}"),
            _ = tokio::time::timeout(Duration::from_secs(5), async {
                while !marker.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }) => assert!(marker.exists()),
        }
        let message: Value = serde_json::from_slice(&std::fs::read(marker).unwrap()).unwrap();
        let mcps = message["params"]["mcpServers"].as_array().unwrap();
        if setting == "{}" {
            assert_eq!(mcps[0]["name"], "kotoyose");
            assert_eq!(mcps[0]["headers"][0]["value"], "Bearer kyd_fixture");
            let url = mcps[0]["url"].as_str().unwrap();
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let http = client
                .post(url)
                .timeout(Duration::from_secs(5))
                .bearer_auth("kyd_fixture")
                .send();
            let command = tokio::select! {
                result = &mut work => panic!("turn stopped before relay request: {result:?}"),
                result = http => panic!("active token was rejected: {:?}", result.unwrap().status()),
                command = connection.next() => command.unwrap(),
            };
            assert!(matches!(
                command,
                crate::delegation_relay::Command::Request(..)
            ));
            drop(work);
            assert_eq!(
                client
                    .post(url)
                    .bearer_auth("kyd_fixture")
                    .send()
                    .await
                    .unwrap()
                    .status(),
                401
            );
        } else {
            assert!(mcps.is_empty());
        }
    }
}

#[cfg(unix)]
mod host_mcp_turns {
    use super::*;
    use crate::native_runner::turn_request::acp_capability;
    use kotoyose_domain::Surface;

    const FINGERPRINT_HEX: &str = "ab";

    fn fingerprint() -> String {
        FINGERPRINT_HEX.repeat(32)
    }

    fn offer(name: &str, origin: &str) -> Value {
        json!({
            "name": name,
            "version": crate::host_mcp::version(name, origin, &[]),
            "description": "",
            "origin": origin,
            "header_names": [],
            "tools": [],
            "all_tools": true,
        })
    }

    fn publish(home: &Path, offers: &[(&str, &str)]) {
        let offers: Vec<_> = offers
            .iter()
            .map(|(name, origin)| offer(name, origin))
            .collect();
        crate::host_mcp::store_catalog(home, &fingerprint(), &json!({ "offers": offers })).unwrap();
    }

    fn approve_versions(home: &Path, versions: &[(&str, &str)]) {
        use std::os::unix::fs::PermissionsExt;
        let versions: serde_json::Map<String, Value> = versions
            .iter()
            .map(|(name, origin)| {
                (
                    (*name).to_owned(),
                    json!(crate::host_mcp::version(name, origin, &[])),
                )
            })
            .collect();
        let path = home.join("host-mcp-approvals.json");
        std::fs::write(
            &path,
            json!({"fingerprint": fingerprint(), "versions": versions}).to_string(),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn host_turn(names: &[&str]) -> Value {
        json!({"token": "kyh_fixture", "names": names})
    }

    fn plan(home: &Path, names: &[&str], relay: bool) -> Option<super::turn_request::HostMcps> {
        let payload = json!({"host_mcps": host_turn(names)});
        super::turn_request::plan_host_mcps(home, &fingerprint(), &payload, relay).unwrap()
    }

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// `app.json` with auto-approve turned on for the Host with this fingerprint.
    fn auto_approve_for(home: &Path, host: &str) {
        std::fs::write(
            home.join("app.json"),
            json!({"host_mcp_auto_approve": true, "host_mcp_auto_approve_host": host}).to_string(),
        )
        .unwrap();
    }

    #[test]
    fn auto_approve_allows_everything_in_the_catalog_including_later_additions() {
        let home = setup();
        auto_approve_for(home.path(), &fingerprint());
        publish(home.path(), &[("docs", "https://docs.example.com")]);
        let first = plan(home.path(), &["docs", "ghost"], true).unwrap();
        assert_eq!(first.allowed, names(&["docs"]));
        assert_eq!(first.warnings.len(), 1);
        assert!(
            first.warnings[0].contains("'ghost'")
                && first.warnings[0].contains("the host hasn't offered it yet"),
            "{:?}",
            first.warnings
        );
        publish(
            home.path(),
            &[
                ("docs", "https://docs.example.com"),
                ("later", "https://later.example.com"),
            ],
        );
        let later = plan(home.path(), &["docs", "later"], true).unwrap();
        assert_eq!(later.allowed, names(&["docs", "later"]));
        assert!(later.warnings.is_empty());
        assert_eq!(later.token, "kyh_fixture");
    }

    #[test]
    fn without_auto_approve_only_the_approved_name_and_version_is_allowed() {
        let home = setup();
        publish(
            home.path(),
            &[
                ("docs", "https://docs.example.com"),
                ("wiki", "https://wiki.example.com"),
            ],
        );
        approve_versions(home.path(), &[("docs", "https://docs.example.com")]);
        let plan_now = plan(home.path(), &["docs", "wiki"], true).unwrap();
        assert_eq!(plan_now.allowed, names(&["docs"]));
        assert_eq!(plan_now.warnings.len(), 1);
        let warning = &plan_now.warnings[0];
        assert!(
            warning.contains("'wiki'") && !warning.contains("'docs'"),
            "{warning}"
        );
        assert!(
            warning.contains("isn't approved on this child"),
            "{warning}"
        );
        // Host が docs の接続先を変えると version が変わり、古い承認では通らない。
        publish(
            home.path(),
            &[
                ("docs", "https://elsewhere.example.com"),
                ("wiki", "https://wiki.example.com"),
            ],
        );
        let changed = plan(home.path(), &["docs"], true).unwrap();
        assert!(changed.allowed.is_empty());
        assert_eq!(changed.warnings.len(), 1);
        assert!(
            changed.warnings[0].contains("'docs'")
                && changed.warnings[0].contains("changed on the host after you approved it")
                && changed.warnings[0].contains("approve it again"),
            "{:?}",
            changed.warnings
        );
        // 原因が違えば別の警告にする (docs は version が変わった、wiki は未承認)。
        let two = plan(home.path(), &["docs", "wiki"], true).unwrap();
        assert_eq!(two.warnings.len(), 2, "{:?}", two.warnings);
        assert!(two.warnings[0].contains("isn't approved") && two.warnings[0].contains("'wiki'"));
        assert!(
            two.warnings[1].contains("changed on the host") && two.warnings[1].contains("'docs'")
        );
    }

    #[test]
    fn warnings_name_the_cause_and_group_names_with_the_same_cause() {
        let home = setup();
        publish(
            home.path(),
            &[
                ("docs", "https://docs.example.com"),
                ("wiki", "https://wiki.example.com"),
            ],
        );
        let planned = plan(home.path(), &["docs", "wiki", "ghost", "phantom"], true).unwrap();
        assert!(planned.allowed.is_empty());
        assert_eq!(planned.warnings.len(), 2, "{:?}", planned.warnings);
        // 未提供 (catalog に無い・未到着): 名前の確認か、Host の一覧の到着を待つ。
        assert_eq!(
            planned.warnings[0],
            "Host MCPs 'ghost', 'phantom' weren't used: the host hasn't offered it yet. Check the name, or wait until the host sends its MCP list to this child."
        );
        // 承認が無い。
        assert_eq!(
            planned.warnings[1],
            "Host MCPs 'docs', 'wiki' weren't used: it isn't approved on this child. Approve it in the child app or turn on auto-approve."
        );
        // catalog がまだ届いていない Child も「未提供」になる。
        let empty = setup();
        let waiting = plan(empty.path(), &["docs"], true).unwrap();
        assert_eq!(waiting.warnings.len(), 1);
        assert!(
            waiting.warnings[0]
                .starts_with("Host MCP 'docs' wasn't used: the host hasn't offered it yet"),
            "{:?}",
            waiting.warnings
        );
    }

    #[test]
    fn a_host_mcp_with_the_same_name_as_the_childs_own_is_not_relayed_and_warns() {
        let home = setup();
        write_policy(
            home.path(),
            json!({"mcp":{"docs":{"type":"stdio","command":"fixture","args":[]}}}),
        );
        let policy = policy(home.path()).unwrap();
        publish(
            home.path(),
            &[
                ("docs", "https://docs.example.com"),
                ("wiki", "https://wiki.example.com"),
            ],
        );
        auto_approve_for(home.path(), &fingerprint());
        let mut payload = turn(home.path());
        payload["preset"]["mcp_refs"] = json!(["child:docs"]);
        payload["host_mcps"] = host_turn(&["docs", "wiki"]);
        let mut host =
            super::turn_request::plan_host_mcps(home.path(), &fingerprint(), &payload, true)
                .unwrap();
        assert_eq!(host.as_ref().unwrap().allowed, names(&["docs", "wiki"]));
        let (_, request) = super::turn_request::resolve_turn_with(
            home.path(),
            &fingerprint(),
            &policy,
            &payload,
            &mut host,
        )
        .unwrap();
        // The child's own `docs` stays; only `wiki` is left to relay.
        assert!(matches!(
            request.mcps["docs"],
            kotoyose_domain::McpServer::Stdio { .. }
        ));
        let host = host.unwrap();
        assert_eq!(host.allowed, names(&["wiki"]));
        assert_eq!(
            host.warnings,
            [
                "Host MCP 'docs' wasn't used: this child has its own MCP with the same name, so the child's own is used."
            ]
        );
    }

    #[test]
    fn host_mcps_are_not_allowed_without_the_local_relay_or_with_a_bad_payload() {
        let home = setup();
        auto_approve_for(home.path(), &fingerprint());
        publish(home.path(), &[("docs", "https://docs.example.com")]);
        let unavailable = plan(home.path(), &["docs"], false).unwrap();
        assert!(unavailable.allowed.is_empty());
        assert_eq!(unavailable.warnings.len(), 1);
        assert!(plan_with(home.path(), json!({})).is_none());
        for bad in [
            json!({"token": "kyd_fixture", "names": ["docs"]}),
            json!({"token": "kyh_fixture", "names": []}),
            json!({"token": "kyh_fixture"}),
            json!("docs"),
        ] {
            assert!(
                super::turn_request::plan_host_mcps(
                    home.path(),
                    &fingerprint(),
                    &json!({"host_mcps": bad}),
                    true
                )
                .is_err(),
                "{bad}"
            );
        }
        // URL に載せられない名前は渡さず、警告にする。
        let odd = plan(home.path(), &["docs", "a/b"], true).unwrap();
        assert_eq!(odd.allowed, names(&["docs"]));
        assert_eq!(odd.warnings.len(), 1);
    }

    fn plan_with(home: &Path, payload: Value) -> Option<super::turn_request::HostMcps> {
        super::turn_request::plan_host_mcps(home, &fingerprint(), &payload, true).unwrap()
    }

    #[test]
    fn capability_mcp_is_accepted_as_write_only_when_the_relayed_mcps_were_dropped() {
        let write = |capability: Value, mcps: bool, host: bool| {
            acp_capability(
                &json!({"capability": capability}),
                &json!({}),
                Surface::Write,
                mcps,
                host,
            )
        };
        assert_eq!(write(json!("mcp"), true, true).unwrap(), "mcp");
        // 中継分が許可されず MCP が空: Host の `mcp` を write として受け付ける。
        assert_eq!(write(json!("mcp"), false, true).unwrap(), "write");
        // host_mcps が付いていない turn の `mcp` は従来どおり拒否する。
        assert!(write(json!("mcp"), false, false).is_err());
        assert_eq!(write(json!("write"), false, false).unwrap(), "write");
        assert!(write(json!("write"), true, true).is_err());
        assert!(write(json!("read"), false, true).is_err());
        // Read では、渡す MCP (中継分を含む) があれば断る。無ければ read。
        let read = |capability: Value, mcps: bool, host: bool| {
            acp_capability(
                &json!({"capability": capability}),
                &json!({}),
                Surface::Read,
                mcps,
                host,
            )
        };
        assert!(read(json!("read"), true, true).is_err());
        assert!(read(json!("read"), true, false).is_err());
        assert_eq!(read(json!("read"), false, true).unwrap(), "read");
        assert!(read(json!("mcp"), false, true).is_err());
    }

    fn fake_acp_script(marker: &Path) -> String {
        format!(
            r#"#!/bin/sh
IFS= read -r init
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"mcpCapabilities":{{"http":true}}}}}}}}'
IFS= read -r new
printf '%s' "$new" > '{m}.tmp'
mv '{m}.tmp' '{m}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s","models":{{"availableModels":[{{"modelId":"m"}}]}}}}}}'
IFS= read -r model
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{}}}}'
IFS= read -r prompt
sleep 30
"#,
            m = marker.display()
        )
    }

    /// 1 件の turn を始め、ACP が `session/new` を受け取るまで進める。
    async fn start_turn(
        listener: &crate::delegation_relay::Listener,
        home: &tempfile::TempDir,
        names: &[&str],
    ) -> (
        crate::delegation_relay::Connection,
        mpsc::Receiver<Event>,
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>>>>,
        Vec<Value>,
    ) {
        let marker = home.path().join("session-new");
        let sha = approved_cli(home.path(), fake_acp_script(&marker).as_bytes());
        let mut payload = turn(home.path());
        payload["route"] = json!({"driver":"cli.acp","profile":"fake-cli","model":"m"});
        payload["declaration_sha256"] = json!(sha);
        // ACP の write は Linux では Grok の隔離が前提なので、read の turn で確かめる。
        // Host は read の上限なら `read` を送る。
        payload["capability"] = json!("read");
        payload["host_mcps"] = host_turn(names);
        let frame = Frame::new(2, "turn", payload);
        let connection = listener.connect();
        let link = connection.link.clone();
        let (sender, events) = mpsc::channel(16);
        let (_input, inputs) = mpsc::channel(4);
        let home_path = home.path().to_path_buf();
        let fingerprint = fingerprint();
        let work = Box::pin(async move {
            let auth_failures = AuthFailures::default();
            execute(
                &home_path,
                &fingerprint,
                &frame,
                &sender,
                Arc::new(ApprovalRegistry::default()),
                Arc::new(RuntimeDispatcher::default()),
                Arc::new(skill_cache::Transfers::default()),
                inputs,
                Some(&link),
                &auth_failures,
                Arc::default(),
            )
            .await
        });
        let mut work = work;
        tokio::select! {
            result = &mut work => panic!("turn stopped before launching ACP: {result:?}"),
            _ = tokio::time::timeout(Duration::from_secs(5), async {
                while !marker.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }) => assert!(marker.exists()),
        }
        let message: Value = serde_json::from_slice(&std::fs::read(&marker).unwrap()).unwrap();
        let mcps = message["params"]["mcpServers"].as_array().unwrap().clone();
        (connection, events, work, mcps)
    }

    async fn first_events(events: &mut mpsc::Receiver<Event>) -> Vec<Value> {
        let mut seen = Vec::new();
        while let Ok(Some(Event::Read(Ok(Some(frame))))) =
            tokio::time::timeout(Duration::from_millis(200), events.recv()).await
        {
            seen.push(json!({"kind": frame.envelope.kind, "payload": frame.payload().unwrap()}));
        }
        seen
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn execute_emits_a_warning_for_unapproved_host_mcps_and_still_runs_without_a_token() {
        let listener = crate::delegation_relay::Listener::start().await.unwrap();
        let home = setup();
        publish(home.path(), &[("docs", "https://docs.example.com")]);
        let (_connection, mut events, work, mcps) = start_turn(&listener, &home, &["docs"]).await;
        // 許可が無いので渡さない。ACP は MCP なしで起動し、turn は続く (終端は出ない)。
        assert!(mcps.is_empty(), "{mcps:?}");
        let seen = first_events(&mut events).await;
        let warning = seen
            .iter()
            .find(|event| event["payload"]["type"] == "warning")
            .unwrap_or_else(|| panic!("no warning in {seen:?}"));
        assert_eq!(warning["kind"], "turn_event");
        let message = warning["payload"]["message"].as_str().unwrap();
        assert!(
            message.contains("'docs'") && message.contains("isn't approved"),
            "{message}"
        );
        assert!(
            !seen
                .iter()
                .any(|event| matches!(event["kind"].as_str(), Some("error" | "result" | "done"))),
            "{seen:?}"
        );
        // 許可が 0 件ならトークンは登録されない。
        let url = format!("{}/docs", listener.host_mcp_url());
        let response = client()
            .post(&url)
            .bearer_auth("kyh_fixture")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401);
        drop(work);
    }

    #[tokio::test]
    async fn a_read_only_acp_turn_drops_relayed_host_mcps_with_a_warning_and_keeps_going() {
        let listener = crate::delegation_relay::Listener::start().await.unwrap();
        let home = setup();
        publish(home.path(), &[("docs", "https://docs.example.com")]);
        // The owner approved it, so the only reason to drop it is the read-only surface.
        approve_versions(home.path(), &[("docs", "https://docs.example.com")]);
        let (_connection, mut events, work, mcps) = start_turn(&listener, &home, &["docs"]).await;
        assert!(mcps.is_empty(), "{mcps:?}");
        let seen = first_events(&mut events).await;
        let warnings: Vec<_> = seen
            .iter()
            .filter(|event| event["payload"]["type"] == "warning")
            .map(|event| event["payload"]["message"].as_str().unwrap())
            .collect();
        assert_eq!(
            warnings,
            ["Host MCP 'docs' wasn't used: read-only turns can't use MCPs."]
        );
        // The turn is still running (no terminal frame), and no token was registered.
        assert!(
            !seen
                .iter()
                .any(|event| matches!(event["kind"].as_str(), Some("error" | "result" | "done"))),
            "{seen:?}"
        );
        let response = client()
            .post(format!("{}/docs", listener.host_mcp_url()))
            .bearer_auth("kyh_fixture")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401);
        drop(work);
    }

    #[test]
    fn a_read_only_acp_turn_still_refuses_the_childs_own_mcp() {
        let home = setup();
        write_policy(
            home.path(),
            json!({"mcp":{"own":{"type":"stdio","command":"fixture","args":[]}}}),
        );
        let policy = policy(home.path()).unwrap();
        let marker = home.path().join("unused");
        let sha = approved_cli(home.path(), fake_acp_script(&marker).as_bytes());
        let mut payload = turn(home.path());
        payload["route"] = json!({"driver":"cli.acp","profile":"fake-cli","model":"m"});
        payload["declaration_sha256"] = json!(sha);
        payload["capability"] = json!("read");
        payload["preset"]["mcp_refs"] = json!(["child:own"]);
        let mut host = None;
        let error = super::turn_request::resolve_turn_with(
            home.path(),
            &fingerprint(),
            &policy,
            &payload,
            &mut host,
        )
        .err()
        .expect("own MCP on a read-only ACP turn is refused");
        assert!(
            error.to_string().contains("requires write surface"),
            "{error}"
        );
    }

    /// `--mcp-config` で渡された設定のファイルを `marker` に写して眠る、偽の claude。
    fn fake_claude(home: &Path, marker: &Path) -> std::path::PathBuf {
        let script = home.join("fake-claude");
        crate::test_script::write_script(
            &script,
            format!(
                r#"#!/bin/sh
while [ $# -gt 0 ]; do
  if [ "$1" = "--mcp-config" ]; then
    cp "$2" '{m}.tmp'
    mv '{m}.tmp' '{m}'
  fi
  shift
done
sleep 30
"#,
                m = marker.display()
            ),
        );
        std::fs::write(
            home.join("app.json"),
            json!({"provider_installs": {"claude-cli": {
                "source": "custom", "custom_path": script,
            }}})
            .to_string(),
        )
        .unwrap();
        script
    }

    /// CLI のセッションは、完了を待たずに Host へ知らせる (途中で止まった turn を続けるため)。
    #[tokio::test]
    async fn a_running_turn_reports_its_session_to_the_host() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let home = setup();
                let script = fake_claude(home.path(), &home.path().join("unused"));
                crate::test_script::write_script(
                    &script,
                    r#"#!/usr/bin/env python3
import json,sys,time
def emit(v): print(json.dumps(v),flush=True)
v=json.loads(sys.stdin.readline())
emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id'],'response':{}}})
sys.stdin.readline()
emit({'type':'system','subtype':'init','session_id':'s'})
emit({'type':'assistant','session_id':'s','message':{'content':[{'type':'text','text':'working'}]}})
time.sleep(30)
"#,
                );
                let (pipe, mut events, task) = start(home.path()).await;
                assert!(pipe.push(Frame::new(1, "turn", turn(home.path()))));
                let frame = loop {
                    let frame = next(&mut events).await;
                    assert_ne!(frame.envelope.kind, "runner_stream_done");
                    // Host へ渡す側 (`Mux::forward`) が受け付ける種類であること。
                    assert!(
                        crate::frame::Operation::Turn
                            .output(&frame.envelope.kind)
                            .is_some(),
                        "{}",
                        frame.envelope.kind
                    );
                    if frame.envelope.kind == kotoyose_protocol::TURN_SESSION {
                        break frame;
                    }
                };
                assert_eq!(frame.payload().unwrap()["runtime_session_id"], "s");
                assert!(pipe.priority(Frame::new(1, "turn_cancel", json!({}))));
                while next(&mut events).await.envelope.kind != "runner_stream_done" {}
                stop(pipe, events, task).await;
            })
            .await;
    }

    /// 許可済みの Host MCP が、`execute` の plan → resolve → attach の順で CLI の MCP 設定に入る。
    /// claude / codex の driver は Read の turn でも MCP を渡すので、read のまま確かめられる。
    #[tokio::test]
    async fn execute_injects_only_the_approved_host_mcp_into_the_clis_mcp_config() {
        let listener = crate::delegation_relay::Listener::start().await.unwrap();
        let home = setup();
        let marker = home.path().join("mcp-config");
        fake_claude(home.path(), &marker);
        publish(
            home.path(),
            &[
                ("docs", "https://docs.example.com"),
                ("wiki", "https://wiki.example.com"),
            ],
        );
        approve_versions(home.path(), &[("docs", "https://docs.example.com")]);
        let mut payload = turn(home.path());
        payload["host_mcps"] = host_turn(&["docs", "wiki", "ghost"]);
        let frame = Frame::new(2, "turn", payload);
        let mut connection = listener.connect();
        let link = connection.link.clone();
        let (sender, mut events) = mpsc::channel(16);
        let (_input, inputs) = mpsc::channel(4);
        let home_path = home.path().to_path_buf();
        let fingerprint = fingerprint();
        let mut work = Box::pin(async move {
            let auth_failures = AuthFailures::default();
            execute(
                &home_path,
                &fingerprint,
                &frame,
                &sender,
                Arc::new(ApprovalRegistry::default()),
                Arc::new(RuntimeDispatcher::default()),
                Arc::new(skill_cache::Transfers::default()),
                inputs,
                Some(&link),
                &auth_failures,
                Arc::default(),
            )
            .await
        });
        tokio::select! {
            result = &mut work => panic!("turn stopped before launching the CLI: {result:?}"),
            _ = tokio::time::timeout(Duration::from_secs(10), async {
                while !marker.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }) => assert!(marker.exists(), "the CLI never got an MCP config"),
        }
        let config: Value = serde_json::from_slice(&std::fs::read(&marker).unwrap()).unwrap();
        let servers = config["mcpServers"].as_object().unwrap();
        // 渡るのは承認済みの docs だけ。ループバックの `/host-mcp/docs` で、Bearer は `kyh_`。
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["docs"], "{config}");
        let docs = &servers["docs"];
        let url = format!("{}/docs", listener.host_mcp_url());
        assert_eq!(docs["url"], url.as_str());
        assert_eq!(docs["headers"]["Authorization"], "Bearer kyh_fixture");
        // 承認の無い wiki と、offer の無い ghost は警告になり、turn は続く。
        let mut warnings = Vec::new();
        while let Ok(Some(Event::Read(Ok(Some(frame))))) =
            tokio::time::timeout(Duration::from_millis(200), events.recv()).await
        {
            let payload = frame.payload().unwrap();
            assert!(
                !matches!(frame.envelope.kind.as_str(), "error" | "result" | "done"),
                "{payload}"
            );
            if payload["type"] == "warning" {
                warnings.push(payload["message"].as_str().unwrap().to_owned());
            }
        }
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("'ghost'") && warnings[0].contains("hasn't offered"));
        assert!(warnings[1].contains("'wiki'") && warnings[1].contains("isn't approved"));
        // 渡した口は生きていて、Host へのフレームになる。承認の無い名前は Child が 403 で止める。
        let response = client()
            .post(format!("{}/wiki", listener.host_mcp_url()))
            .bearer_auth("kyh_fixture")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
        let docs_call = client()
            .post(&url)
            .bearer_auth("kyh_fixture")
            .body("{}")
            .send();
        let command = tokio::select! {
            result = docs_call => panic!("approved request was answered locally: {:?}", result.unwrap().status()),
            command = connection.next() => command.unwrap(),
        };
        assert!(matches!(
            command,
            crate::delegation_relay::Command::Request(..)
        ));
        // turn が終わるとトークンは無効になる。
        drop(work);
        let response = client()
            .post(&url)
            .bearer_auth("kyh_fixture")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401);
    }

    #[tokio::test]
    async fn approved_host_mcps_are_attached_through_the_loopback_and_the_rest_get_403() {
        let listener = crate::delegation_relay::Listener::start().await.unwrap();
        let home = setup();
        publish(
            home.path(),
            &[
                ("docs", "https://docs.example.com"),
                ("wiki", "https://wiki.example.com"),
            ],
        );
        approve_versions(home.path(), &[("docs", "https://docs.example.com")]);
        let host = plan(home.path(), &["docs", "wiki"], true).unwrap();
        let mut connection = listener.connect();
        let link = connection.link.clone();
        let mut mcps = BTreeMap::new();
        let turn = super::attach_host_mcps(Some(&host), Some(&link), &mut mcps).unwrap();
        // 渡すのは許可した docs だけ。ループバックの `/host-mcp/docs` へ向け、Bearer は `kyh_`。
        assert_eq!(mcps.len(), 1);
        let kotoyose_domain::McpServer::Http { url, headers } = &mcps["docs"] else {
            panic!("expected an HTTP MCP")
        };
        assert_eq!(url, &format!("{}/docs", listener.host_mcp_url()));
        assert_eq!(headers["Authorization"], "Bearer kyh_fixture");
        // 許可していない名前は Child が 403 で止め、Host へは何も出ない。
        let wiki = format!("{}/wiki", listener.host_mcp_url());
        let response = client()
            .post(&wiki)
            .bearer_auth("kyh_fixture")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
        assert!(connection.try_next().is_none());
        // 許可した名前は Host へのフレームになる。
        let docs = client()
            .post(url)
            .bearer_auth("kyh_fixture")
            .body("{}")
            .send();
        let command = tokio::select! {
            result = docs => panic!("approved request was answered locally: {:?}", result.unwrap().status()),
            command = connection.next() => command.unwrap(),
        };
        let crate::delegation_relay::Command::Request(request, _reply) = command else {
            panic!("expected a relay request")
        };
        assert_eq!(request.mcp.as_deref(), Some("docs"));
        assert_eq!(request.token, "kyh_fixture");
        // turn が終わるとトークンは無効になる。
        drop(turn);
        let response = client()
            .post(url)
            .bearer_auth("kyh_fixture")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401);
        // 許可が 0 件なら何も登録せず、足しもしない。
        let none = plan(home.path(), &["wiki"], true).unwrap();
        let mut mcps = BTreeMap::new();
        assert!(
            super::attach_host_mcps(Some(&none), Some(&link), &mut mcps)
                .unwrap()
                .is_none()
        );
        assert!(mcps.is_empty());
        assert!(
            super::attach_host_mcps(Some(&host), None, &mut mcps)
                .unwrap()
                .is_none()
        );
    }
}

#[cfg(unix)]
fn command_start_payload(home: &Path, command: &str) -> Value {
    json!({
        "command_id": "cmd_0123456789abcdef", "command": command, "root": home,
        "timeout_seconds": 60, "output_limit_bytes": 1_048_576,
    })
}

/// Host の `command_cancel` が runner まで届くと、コマンドはプロセスツリーごと止まる (その後の frame は返らない)。
#[cfg(unix)]
#[tokio::test]
async fn command_cancel_stops_the_whole_process_tree_through_the_runner() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let home = setup();
            let (pipe, mut events, task) = start(home.path()).await;
            let start_frame = Frame::new(
                1,
                kotoyose_protocol::command::START,
                command_start_payload(home.path(), "sleep 300 & echo $!; wait"),
            );
            assert!(pipe.push(start_frame));
            assert_eq!(
                next(&mut events).await.envelope.kind,
                kotoyose_protocol::command::STATUS
            );
            let mut seen = Vec::new();
            let pid = loop {
                let frame = next(&mut events).await;
                assert_eq!(frame.envelope.kind, kotoyose_protocol::command::OUTPUT);
                seen.extend(
                    frame
                        .payload_as::<kotoyose_protocol::command::Output>()
                        .unwrap()
                        .decode()
                        .unwrap(),
                );
                if let Ok(pid) = String::from_utf8_lossy(&seen).trim().parse::<i32>() {
                    break pid;
                }
            };
            // SAFETY: シグナル 0 は存在の確認だけ。
            assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
            assert!(pipe.priority(Frame::new(1, kotoyose_protocol::command::CANCEL, json!({}))));
            // 取消のあとは command の終端を返さず、stream の終わりだけを知らせる。
            let done = next(&mut events).await;
            assert_eq!(
                (done.envelope.stream, done.envelope.kind.as_str()),
                (0, "runner_stream_done")
            );
            let mut gone = false;
            for _ in 0..60 {
                // SAFETY: シグナル 0 は存在の確認だけ。
                if unsafe { libc::kill(pid, 0) } != 0 {
                    gone = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(gone, "the command's process tree survived command_cancel");
            stop(pipe, events, task).await;
        })
        .await;
}

/// policy が許さない Child は、Host が送ってきても動かさない。
#[cfg(unix)]
#[tokio::test]
async fn a_command_is_refused_when_the_policy_turns_background_commands_off() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let home = setup();
            write_policy(home.path(), json!({"background_commands": false}));
            let (pipe, mut events, task) = start(home.path()).await;
            let marker = home.path().join("ran");
            let start_frame = Frame::new(
                1,
                kotoyose_protocol::command::START,
                command_start_payload(home.path(), &format!("touch {}", marker.display())),
            );
            assert!(pipe.push(start_frame));
            let error = next(&mut events).await;
            assert_eq!(error.envelope.kind, kotoyose_protocol::command::ERROR);
            assert!(
                error.payload().unwrap()["message"]
                    .as_str()
                    .unwrap()
                    .contains("turned off")
            );
            assert_eq!(next(&mut events).await.envelope.kind, "runner_stream_done");
            assert!(!marker.exists());
            stop(pipe, events, task).await;
        })
        .await;
}
