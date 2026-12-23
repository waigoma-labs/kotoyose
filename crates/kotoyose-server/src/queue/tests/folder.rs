//! `set_working_folder` を、本物の turn の grant で呼んでから、次の turn が動くフォルダを確かめる。
//! 画面や前の turn が持つ古いフォルダで戻らないことも、送信と待ちキューの両方で確かめる。
use super::*;

/// `turn_start` の alias を、委譲先を持つ (= `kotoyose` MCP を渡す) ものにする。
fn configure(state: &mut AppState) {
    let yaml = format!(
        "{YAML}  lead: {{connection: local, model: m, delegates: [reader], surface: full, allow_cwd_override: true, cwd_allowed_roots: ['/tmp']}}\n  narrow: {{connection: local, model: m, delegates: [reader], surface: write, allow_cwd_override: true, cwd_allowed_roots: ['/tmp']}}\n"
    );
    *state.config.try_write().unwrap() = ConfigV2::from_yaml_str(&yaml).unwrap();
}

fn world() -> World {
    let world = World::build(
        StoragePool::memory(),
        format!("q-{}", uuid::Uuid::new_v4()),
        configure,
    );
    world.state.set_self_url("127.0.0.1:1".parse().unwrap());
    world
}

/// 画面の送信: alias とフォルダを指定する。
fn send(world: &World, alias: &str, text: &str, cwd: &str) -> TurnStart {
    let mut start = world.turn_start(text, TurnOrigin::Direct);
    start.body = serde_json::from_value(json!({
        "model": alias, "stream": true, "cwd": cwd,
        "messages": [{"role": "user", "content": text}],
    }))
    .unwrap();
    start
}

/// 送って、driver が受け取った要求を返す。
async fn begin(world: &World, start: TurnStart) -> TurnRequest {
    let seen = world.script.requests().len();
    start_turn(world.state.clone(), start).await.unwrap();
    until(|| world.script.requests().len() > seen).await;
    world.script.requests()[seen].clone()
}

/// turn に渡った `kotoyose` MCP の token で、MCP を呼ぶ。
async fn mcp(world: &World, turn: &TurnRequest, method: &str, params: Value) -> Value {
    let kotoyose_domain::McpServer::Http { headers, .. } = &turn.mcps["kotoyose"] else {
        panic!("an HTTP MCP server");
    };
    let request = Request::builder()
        .method("POST")
        .uri("http://localhost/v1/mcp")
        .header("authorization", &headers["Authorization"])
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string(),
        ))
        .unwrap();
    let response = build_router(world.state.clone())
        .oneshot(request)
        .await
        .unwrap();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice::<Value>(&bytes).unwrap()["result"].take()
}

async fn offered(world: &World, turn: &TurnRequest) -> bool {
    mcp(world, turn, "tools/list", json!({})).await["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "set_working_folder")
}

async fn move_to(world: &World, turn: &TurnRequest, path: &str) -> Value {
    mcp(
        world,
        turn,
        "tools/call",
        json!({"name": "set_working_folder", "arguments": {"path": path}}),
    )
    .await
}

async fn saved(world: &World) -> Option<String> {
    world
        .state
        .sessions
        .get_session_settings(&world.key)
        .await
        .unwrap()
        .cwd
}

async fn finish(world: &World) {
    world.script.gate.notify_one();
    world.quiet().await;
}

fn folders() -> (tempfile::TempDir, String, String) {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let base = root.path().canonicalize().unwrap();
    for name in ["work", "tree"] {
        std::fs::create_dir(base.join(name)).unwrap();
    }
    let path = |name: &str| base.join(name).to_str().unwrap().to_owned();
    let (work, tree) = (path("work"), path("tree"));
    (root, work, tree)
}

fn folder_of(turn: &TurnRequest) -> Option<&str> {
    turn.cwd.as_deref()
}

#[tokio::test]
async fn the_next_turn_runs_in_the_moved_folder_despite_stale_values() {
    let _shared = GLOBAL.read().await;
    let world = world();
    let (_root, work, tree) = folders();
    let first = begin(&world, send(&world, "lead", "gate one", &work)).await;
    assert!(offered(&world, &first).await);
    let result = move_to(&world, &first, "../tree").await;
    assert_eq!(result["isError"], false, "{result}");
    let value: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        value,
        json!({"cwd": tree, "previous_cwd": work, "applies_from": "next turn"})
    );
    // 画面の turn の間に積んだ項目は、古いフォルダを持つ。
    let mut queued = world.body("queued one");
    queued["settings"]["model"] = json!("lead");
    queued["settings"]["cwd"] = json!(work);
    let (status, _) = world.call("POST", &world.url(""), Some(queued)).await;
    assert!(status < 300, "{status}");
    world.script.gate.notify_one();
    until(|| world.script.requests().len() > 1).await;
    world.quiet().await;
    assert_eq!(folder_of(&world.script.requests()[1]), Some(tree.as_str()));

    // 画面が古い値のまま送っても、戻らない。
    let stale = begin(&world, send(&world, "lead", "stale", &work)).await;
    assert_eq!(folder_of(&stale), Some(tree.as_str()));
    world.quiet().await;
    assert_eq!(saved(&world).await.as_deref(), Some(tree.as_str()));

    // 利用者が前のフォルダを選び直したら、それを使う。
    let (status, _) = world
        .call(
            "PUT",
            "/admin/sessions/settings",
            Some(json!({"conversation_key": world.key, "cwd": work})),
        )
        .await;
    assert_eq!(status, 200);
    let chosen = begin(&world, send(&world, "lead", "chosen", &work)).await;
    assert_eq!(folder_of(&chosen), Some(work.as_str()));
    world.quiet().await;
    assert_eq!(saved(&world).await.as_deref(), Some(work.as_str()));
}

#[tokio::test]
async fn a_folder_the_user_picked_during_the_turn_is_kept() {
    let _shared = GLOBAL.read().await;
    let world = world();
    let (_root, work, tree) = folders();
    let turn = begin(&world, send(&world, "lead", "gate one", &work)).await;
    let other = format!("{tree}/../tree");
    let (status, _) = world
        .call(
            "PUT",
            "/admin/sessions/settings",
            Some(json!({"conversation_key": world.key, "cwd": other})),
        )
        .await;
    assert_eq!(status, 200);
    let result = move_to(&world, &turn, &tree).await;
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(saved(&world).await, Some(other));
    finish(&world).await;
}

#[tokio::test]
async fn a_turn_below_full_access_cannot_move_the_folder() {
    let _shared = GLOBAL.read().await;
    let world = world();
    let (_root, work, tree) = folders();
    let turn = begin(&world, send(&world, "narrow", "gate one", &work)).await;
    assert!(!offered(&world, &turn).await);
    let result = move_to(&world, &turn, &tree).await;
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(saved(&world).await, Some(work));
    finish(&world).await;
}
