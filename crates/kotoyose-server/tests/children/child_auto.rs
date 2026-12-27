//! 実際の mTLS の hello から、接続・place・models の自動作成までを通して確かめる。
//! 適用の順番 (世代・commit の失敗) は `src/child_auto_apply_tests.rs`。
use crate::child_mtls::{Socket, TestHost, WAIT, hello_with, identity, record, recv};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use http_body_util::BodyExt;
use kotoyose_domain::{ConfigV2, Driver, Placement};
use kotoyose_protocol::{MODEL_LIST_FEATURE, model_list_kinds};
use kotoyose_server::build_router;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;

const BASE: &str = "version: 2
connections:
  claude-local: {driver: claude, auth: {kind: subscription}, data_policy: no_training}
models:
  claude/sonnet: {connections: [claude-local]}
";
const ROOTS: &[&str] = &["/srv/me/work"];

async fn host_with(child: &rcgen::CertifiedKey<rcgen::KeyPair>, yaml: &str) -> TestHost {
    TestHost::start_with(
        Some(json!({"children":[record(child, false)],"codes":[]})),
        ConfigV2::from_yaml_str(yaml).unwrap(),
    )
    .await
}

async fn call(
    host: &TestHost,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    send_request(host, method, path, body, true, true).await
}

/// `authenticated` / `csrf` で、認証と管理 UI の CSRF ヘッダーを付けるかを選べる。
async fn send_request(
    host: &TestHost,
    method: &str,
    path: &str,
    body: Option<Value>,
    authenticated: bool,
    csrf: bool,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("http://localhost{path}"))
        .header("content-type", "application/json");
    if authenticated {
        request = request.header(
            "authorization",
            format!("Basic {}", STANDARD.encode("admin:test-secret")),
        );
    }
    if csrf {
        request = request
            .header("origin", "http://localhost")
            .header("x-kotoyose-admin", "1");
    }
    let request = request
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = tower::ServiceExt::oneshot(build_router(host.state.clone()), request)
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// 条件を満たすまで待つ (裏の適用は hello_ok の後に走る)。
async fn until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    for _ in 0..250 {
        if done().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never reached: {what}");
}

async fn has_connection(host: &TestHost, name: &str) -> bool {
    host.state
        .config
        .read()
        .await
        .connections
        .contains_key(name)
}

fn auto(host: &TestHost) -> Option<Value> {
    host.registry().auto("win")
}

async fn win_view(host: &TestHost) -> Value {
    let (_, body) = call(host, "GET", "/admin/children", None).await;
    body["children"][0]["auto"].clone()
}

fn note_kinds(view: &Value) -> Vec<String> {
    view["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| note["kind"].as_str().unwrap().to_owned())
        .collect()
}

/// 最初の hello を送り、接続・place が設定に入るまで待つ。
async fn first_hello(host: &TestHost, child: &rcgen::CertifiedKey<rcgen::KeyPair>) -> Socket {
    let mut ws = host.connect(Some(child)).await;
    let welcome = hello_with(&mut ws, &["claude.agent-sdk", "agy-cli"], ROOTS, &[]).await;
    assert_eq!(welcome.kind, "hello_ok");
    until("the auto connections", async || {
        has_connection(host, "claude-child-win").await
            && host.state.config.read().await.places.contains_key("win")
    })
    .await;
    hello_handled(host, 0).await;
    ws
}

/// hello の後の適用が (何もしない場合も) 終わるまで待つ。`before` は hello を送る前の `child_auto_runs`。
async fn hello_handled(host: &TestHost, before: u64) {
    until("the hello to be handled", async || {
        host.state.child_auto_runs() > before
    })
    .await;
}

#[tokio::test]
async fn a_hello_creates_connections_a_place_and_model_pins_and_records_them() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let _ws = first_hello(&host, &child).await;
    {
        let config = host.state.config.read().await;
        let claude = &config.connections["claude-child-win"];
        assert_eq!(claude.driver, Driver::Claude);
        assert_eq!(claude.on, Placement::Child("win".into()));
        assert_eq!(claude.provider.as_deref(), Some("claude"));
        // Host の subscription 接続から data_policy を写す。
        assert_eq!(
            claude.data_policy,
            config.connections["claude-local"].data_policy
        );
        let agy = &config.connections["agy-child-win"];
        assert_eq!(agy.driver, Driver::Acp);
        assert_eq!(agy.provider.as_deref(), Some("agy-cli"));
        assert_eq!(config.places["win"].cwd.as_deref(), Some("/srv/me/work"));
        // connections を並べているモデルには、同じ provider の接続を足す。
        assert_eq!(
            config.models["claude/sonnet"].connections,
            ["claude-local", "claude-child-win"]
        );
    }
    // children.json に記録が残り、他の項目は保たれる。
    let saved: Value =
        serde_json::from_slice(&std::fs::read(host.home.path().join("children.json")).unwrap())
            .unwrap();
    assert_eq!(saved["children"][0]["custom_field"], "preserved");
    let recorded = &saved["children"][0]["auto"];
    assert_eq!(
        recorded["connections"]["claude-child-win"]["provider"],
        "claude"
    );
    assert_eq!(
        recorded["connections"]["agy-child-win"]["provider"],
        "antigravity"
    );
    assert_eq!(recorded["place"]["name"], "win");

    // Children の一覧の JSON。hash は出さない。
    let view = win_view(&host).await;
    assert_eq!(view["enabled"], true);
    assert_eq!(
        view["connections"]["claude-child-win"],
        json!({"provider": "claude"})
    );
    assert_eq!(view["place"], json!({"name": "win"}));
    assert_eq!(view["dismissed_providers"], json!([]));
    assert!(note_kinds(&view).contains(&"created".to_owned()));
    assert!(note_kinds(&view).contains(&"place_created".to_owned()));
    assert!(!view.to_string().contains("hash"));
    host.finish().await;
}

#[tokio::test]
async fn a_second_hello_changes_nothing() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let first = first_hello(&host, &child).await;
    let config = host.state.config.read().await.clone();
    let recorded = auto(&host);
    drop(first);

    let mut ws = host.connect(Some(&child)).await;
    hello_with(&mut ws, &["claude.agent-sdk", "agy-cli"], ROOTS, &[]).await;
    // 今度は「既にある」だけが理由に残る。
    until("the second reconcile", async || {
        let kinds = note_kinds(&win_view(&host).await);
        kinds.contains(&"exists".to_owned()) && !kinds.contains(&"created".to_owned())
    })
    .await;
    assert_eq!(*host.state.config.read().await, config);
    assert_eq!(auto(&host), recorded);
    host.finish().await;
}

#[tokio::test]
async fn dropping_an_adapter_removes_its_connection_only_after_two_hellos_in_a_row() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let first = first_hello(&host, &child).await;
    drop(first);

    // 1 回目: claude が欠けても消さない (CLI の更新中などの一時的な欠落かもしれない)。
    let runs = host.state.child_auto_runs();
    let mut ws = host.connect(Some(&child)).await;
    hello_with(&mut ws, &["agy-cli"], ROOTS, &[]).await;
    hello_handled(&host, runs).await;
    assert!(has_connection(&host, "claude-child-win").await);
    assert_eq!(auto(&host).unwrap()["missing_providers"], json!(["claude"]));
    let view = win_view(&host).await;
    assert!(note_kinds(&view).contains(&"removal_pending".to_owned()));

    // 戻ってくれば、欠けの印は外れる。
    drop(ws);
    let runs = host.state.child_auto_runs();
    let mut ws = host.connect(Some(&child)).await;
    hello_with(&mut ws, &["claude.agent-sdk", "agy-cli"], ROOTS, &[]).await;
    hello_handled(&host, runs).await;
    assert!(has_connection(&host, "claude-child-win").await);
    assert!(auto(&host).unwrap().get("missing_providers").is_none());

    // 続けて 2 回欠けたら消える。
    for _ in 0..2 {
        drop(ws);
        let runs = host.state.child_auto_runs();
        ws = host.connect(Some(&child)).await;
        hello_with(&mut ws, &["agy-cli"], ROOTS, &[]).await;
        hello_handled(&host, runs).await;
    }
    let config = host.state.config.read().await.clone();
    assert!(!config.connections.contains_key("claude-child-win"));
    assert!(config.connections.contains_key("agy-child-win"));
    assert!(config.places.contains_key("win"));
    // models の並びから外れ、元の形に戻る。
    assert_eq!(config.models["claude/sonnet"].connections, ["claude-local"]);
    let recorded = auto(&host).unwrap();
    assert!(recorded["connections"].get("claude-child-win").is_none());
    assert!(recorded["connections"]["agy-child-win"].is_object());
    assert!(recorded.get("missing_providers").is_none());
    assert_eq!(recorded["place"]["name"], "win");
    host.finish().await;
}

#[tokio::test]
async fn a_hello_without_adapters_makes_a_place_but_no_connections() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let mut ws = host.connect(Some(&child)).await;
    // 古い Child: adapters が無い。
    crate::child_mtls::hello_raw(
        &mut ws,
        json!({"protocol":2,"version":"1.0.0","features":[],"mcp":[],"workspace_policy":{"workspace_roots":ROOTS}}),
    )
    .await;
    until("the place", async || {
        host.state.config.read().await.places.contains_key("win")
    })
    .await;
    assert_eq!(
        host.state.config.read().await.connections.len(),
        1,
        "only the hand-made connection"
    );
    host.finish().await;
}

#[tokio::test]
async fn the_setting_turns_the_whole_thing_off() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let (status, body) = call(&host, "GET", "/admin/settings/child-auto-connections", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"enabled": true, "configured": false, "default": true})
    );
    let (status, body) = call(
        &host,
        "PUT",
        "/admin/settings/child-auto-connections",
        Some(json!({"enabled": false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    assert_eq!(body["configured"], true);
    assert!(
        !host
            .state
            .config
            .read()
            .await
            .child_auto_connections()
            .unwrap()
    );
    let (status, _) = call(
        &host,
        "PUT",
        "/admin/settings/child-auto-connections",
        Some(json!({"enabled": "no"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let before = host.state.config.read().await.clone();
    let runs = host.state.child_auto_runs();
    let mut ws = host.connect(Some(&child)).await;
    hello_with(&mut ws, &["claude.agent-sdk"], ROOTS, &[]).await;
    // hello の適用が終わるのを待ってから、何も起きていないことを確かめる。
    hello_handled(&host, runs).await;
    assert_eq!(*host.state.config.read().await, before);
    assert_eq!(auto(&host), None);
    assert_eq!(win_view(&host).await["enabled"], false);

    // 接続したまま on に戻せば、保存済みの hello で作られる (再接続は待たない。応答も待たせず裏で動く)。
    let runs = host.state.child_auto_runs();
    let (status, body) = call(
        &host,
        "PUT",
        "/admin/settings/child-auto-connections",
        Some(json!({"enabled": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    hello_handled(&host, runs).await;
    assert!(has_connection(&host, "claude-child-win").await);
    assert!(host.state.config.read().await.places.contains_key("win"));
    assert!(auto(&host).unwrap()["connections"]["claude-child-win"].is_object());
    host.finish().await;
}

#[tokio::test]
async fn a_place_set_to_the_same_folders_as_its_child_keeps_up_with_it() {
    let child = identity();
    // 自動作成が off でも、place ごとに選んだ「Child と同じ」は働く。
    let host = host_with(
        &child,
        "version: 2
settings: {child_auto_connections: false}
places:
  win: {on: 'child:win', cwd: /srv/me/work, roots: [/srv/me/work]}
  home: {on: host}
",
    )
    .await;
    let put = async |name: &str, body: Value| {
        call(&host, "PUT", &format!("/admin/places/{name}"), Some(body)).await
    };
    let place = async || host.state.config.read().await.places["win"].clone();
    let same =
        json!({"on": "child:win", "cwd": "/srv/me/work", "roots": [], "same_as_child": true});

    // Host の place や、知らない Child には合わせられない。
    let unknown = json!({"on": "child:other", "same_as_child": true});
    assert_eq!(put("x", unknown).await.0, StatusCode::CONFLICT);
    assert_eq!(
        put("home", json!({"on": "host", "same_as_child": true}))
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        put("win", json!({"on": "child:win", "same_as_child": "yes"}))
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let runs = host.state.child_auto_runs();
    let mut ws = host.connect(Some(&child)).await;
    hello_with(
        &mut ws,
        &["claude.agent-sdk"],
        &["/srv/me", "/srv/me/"],
        &[],
    )
    .await;
    hello_handled(&host, runs).await;
    // 今ある place は、選ぶまで変わらない。
    assert_eq!(place().await.roots, ["/srv/me/work"]);
    let view = win_view(&host).await;
    assert_eq!(view["folders"], json!(["/srv/me"]));
    assert_eq!(view["following"], json!([]));

    let (status, body) = put("win", same.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(place().await.roots, ["/srv/me"]);
    assert_eq!(place().await.cwd.as_deref(), Some("/srv/me/work"));
    assert_eq!(win_view(&host).await["following"], json!(["win"]));
    // 印を知らない呼び出しが roots を変えずに保存しても、合わせたまま。
    let plain = json!({"on": "child:win", "roots": ["/srv/me"], "description": "d"});
    assert_eq!(put("win", plain).await.0, StatusCode::OK);
    assert_eq!(win_view(&host).await["following"], json!(["win"]));

    // Child の許可が変わると、次の接続で place も変わる。
    let runs = host.state.child_auto_runs();
    let mut ws = host.connect(Some(&child)).await;
    hello_with(&mut ws, &["claude.agent-sdk"], &["/data", "/srv/me"], &[]).await;
    hello_handled(&host, runs).await;
    assert_eq!(place().await.roots, ["/data", "/srv/me"]);
    assert!(!has_connection(&host, "claude-child-win").await);

    // `Only some folders` にすると、中身が同じでも合わせるのをやめる。
    let own = json!({"on": "child:win", "roots": ["/data", "/srv/me"], "same_as_child": false});
    assert_eq!(put("win", own).await.0, StatusCode::OK);
    assert_eq!(win_view(&host).await["following"], json!([]));
    let runs = host.state.child_auto_runs();
    let mut ws = host.connect(Some(&child)).await;
    hello_with(&mut ws, &["claude.agent-sdk"], &["/srv"], &[]).await;
    hello_handled(&host, runs).await;
    assert_eq!(place().await.roots, ["/data", "/srv/me"]);

    // cwd を書かなければ、Child の先頭のフォルダにする。失効した Child には合わせられない。
    assert_eq!(
        put("new", json!({"on": "child:win", "same_as_child": true}))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        host.state.config.read().await.places["new"].cwd.as_deref(),
        Some("/srv")
    );
    host.registry().revoke("win").unwrap();
    assert_eq!(put("win", same).await.0, StatusCode::CONFLICT);
    host.finish().await;
}

#[tokio::test]
async fn turning_the_setting_on_leaves_disconnected_children_alone() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    call(
        &host,
        "PUT",
        "/admin/settings/child-auto-connections",
        Some(json!({"enabled": false})),
    )
    .await;
    let before = host.state.config.read().await.clone();
    // 接続していない Child は、on に戻しても何も起きない (次の hello で作られる)。
    let runs = host.state.child_auto_runs();
    let (status, _) = call(
        &host,
        "PUT",
        "/admin/settings/child-auto-connections",
        Some(json!({"enabled": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    hello_handled(&host, runs).await;
    let mut after = host.state.config.read().await.clone();
    after.set_child_auto_connections(Some(false));
    assert_eq!(after, before);
    assert_eq!(auto(&host), None);
    host.finish().await;
}

#[tokio::test]
async fn the_setting_and_recreate_need_authentication_and_the_csrf_header() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let settings = "/admin/settings/child-auto-connections";
    let recreate = "/admin/children/win/auto/recreate";
    let off = Some(json!({"enabled": false}));
    for (method, path, body) in [("PUT", settings, off), ("POST", recreate, None)] {
        let (status, _) = send_request(&host, method, path, body.clone(), false, false).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        let (status, _) = send_request(&host, method, path, body.clone(), false, true).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        // 認証があっても、CSRF のヘッダーが無ければ断る。
        let (status, _) = send_request(&host, method, path, body, true, false).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
    }
    // どれも何も変えていない。
    assert!(
        host.state
            .config
            .read()
            .await
            .child_auto_connections()
            .unwrap()
    );
    assert_eq!(auto(&host), None);
    host.finish().await;
}

#[tokio::test]
async fn purge_removes_what_was_made_even_when_the_setting_is_off() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let ws = first_hello(&host, &child).await;
    drop(ws);
    call(
        &host,
        "PUT",
        "/admin/settings/child-auto-connections",
        Some(json!({"enabled": false})),
    )
    .await;
    call(&host, "DELETE", "/admin/children/win", None).await;
    let (status, body) = call(&host, "DELETE", "/admin/children/win?purge=true", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let config = host.state.config.read().await.clone();
    assert!(
        !config
            .connections
            .keys()
            .any(|name| name.ends_with("-child-win"))
    );
    assert!(!config.places.contains_key("win"));
    assert_eq!(config.models["claude/sonnet"].connections, ["claude-local"]);
    assert!(!config.child_auto_connections().unwrap());
    host.finish().await;
}

#[tokio::test]
async fn revoke_keeps_everything_and_purge_removes_what_was_made() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let ws = first_hello(&host, &child).await;

    // 失効していない Child の purge は断られ、何も消えない。
    let (status, _) = call(&host, "DELETE", "/admin/children/win?purge=true", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(has_connection(&host, "claude-child-win").await);
    assert!(auto(&host).is_some());
    drop(ws);

    // 失効では何も消さない。
    let (status, _) = call(&host, "DELETE", "/admin/children/win", None).await;
    assert_eq!(status, StatusCode::OK);
    {
        let config = host.state.config.read().await;
        assert!(config.connections.contains_key("claude-child-win"));
        assert!(config.places.contains_key("win"));
    }
    assert!(auto(&host).is_some());

    // purge で、自動で作った接続・place が消え、models の並びも戻る。
    let (status, body) = call(&host, "DELETE", "/admin/children/win?purge=true", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "deleted");
    let kinds: Vec<_> = body["auto_notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| note["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"removed") && kinds.contains(&"place_removed"));
    let config = host.state.config.read().await.clone();
    assert!(
        !config
            .connections
            .keys()
            .any(|name| name.ends_with("-child-win"))
    );
    assert!(!config.places.contains_key("win"));
    assert_eq!(config.models["claude/sonnet"].connections, ["claude-local"]);
    assert!(host.registry().child("win").is_none());
    host.finish().await;
}

#[tokio::test]
async fn purge_keeps_what_was_edited_by_hand() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let ws = first_hello(&host, &child).await;
    drop(ws);
    {
        let mut config = host.state.config.write().await;
        let mut next = config.clone();
        next.connections
            .get_mut("claude-child-win")
            .unwrap()
            .show_quota = false;
        *config = next;
    }
    call(&host, "DELETE", "/admin/children/win", None).await;
    let (_, body) = call(&host, "DELETE", "/admin/children/win?purge=true", None).await;
    let kinds: Vec<_> = body["auto_notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| note["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"kept_edited"), "{kinds:?}");
    assert!(has_connection(&host, "claude-child-win").await);
    assert!(!has_connection(&host, "agy-child-win").await);
    host.finish().await;
}

#[tokio::test]
async fn recreate_brings_back_what_was_deleted_by_hand_even_while_offline() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let first = first_hello(&host, &child).await;
    drop(first);

    // 手で消す (API の削除と同じく、設定から外して models の並びも直す)。
    {
        let mut guard = host.state.config.write().await;
        let mut next = guard.clone();
        next.connections.remove("claude-child-win");
        next.models
            .get_mut("claude/sonnet")
            .unwrap()
            .connections
            .retain(|name| name != "claude-child-win");
        *guard = next.into_materialized_yaml().unwrap().0;
    }
    // 次の hello で手で消されたと判る。作り直さない。
    let mut ws = host.connect(Some(&child)).await;
    hello_with(&mut ws, &["claude.agent-sdk", "agy-cli"], ROOTS, &[]).await;
    until("dismissed", async || {
        win_view(&host).await["dismissed_providers"] == json!(["claude"])
    })
    .await;
    assert!(!has_connection(&host, "claude-child-win").await);
    assert!(note_kinds(&win_view(&host).await).contains(&"dismissed".to_owned()));

    // Child を切る。未接続でも「作り直す」は保存済みの adapters で動く。
    drop(ws);
    until("the child to go offline", async || {
        host.state.child_hub.names().is_empty()
    })
    .await;
    let (status, body) = call(&host, "POST", "/admin/children/win/auto/recreate", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ok");
    assert_eq!(body["auto"]["dismissed_providers"], json!([]));
    assert_eq!(
        body["auto"]["connections"]["claude-child-win"],
        json!({"provider": "claude"})
    );
    assert!(note_kinds(&body["auto"]).contains(&"created".to_owned()));
    let config = host.state.config.read().await.clone();
    assert!(config.connections.contains_key("claude-child-win"));
    assert_eq!(
        config.models["claude/sonnet"].connections,
        ["claude-local", "claude-child-win"]
    );
    assert_eq!(auto(&host).unwrap()["dismissed_providers"], json!(null));

    // 知らない Child は 404。
    let (status, _) = call(&host, "POST", "/admin/children/nobody/auto/recreate", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    host.finish().await;
}

#[tokio::test]
async fn a_created_connection_triggers_a_model_list_request_to_the_child() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let mut ws = host.connect(Some(&child)).await;
    hello_with(&mut ws, &["claude.agent-sdk"], ROOTS, &[MODEL_LIST_FEATURE]).await;
    // 作った接続 (claude-child-win) の一覧を、Child へ取りに来る。
    let request = timeout(WAIT, async {
        loop {
            let frame = recv(&mut ws).await;
            if frame.kind == model_list_kinds::LIST {
                break frame;
            }
        }
    })
    .await
    .expect("the host asks the child for the model list");
    assert_eq!(request.payload["driver"], "claude");
    assert_eq!(request.payload["provider"], "claude");
    host.finish().await;
}

#[tokio::test]
async fn recreate_is_refused_with_409_while_off_or_after_revocation() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let path = "/admin/children/win/auto/recreate";
    call(
        &host,
        "PUT",
        "/admin/settings/child-auto-connections",
        Some(json!({"enabled": false})),
    )
    .await;
    let (status, body) = call(&host, "POST", path, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["detail"], "child auto connections are turned off");

    call(
        &host,
        "PUT",
        "/admin/settings/child-auto-connections",
        Some(json!({"enabled": null})),
    )
    .await;
    call(&host, "DELETE", "/admin/children/win", None).await;
    let (status, body) = call(&host, "POST", path, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["detail"], "child is revoked");
    assert_eq!(auto(&host), None);
    host.finish().await;
}

#[tokio::test]
async fn a_provider_that_came_back_while_off_loses_its_mark_when_turned_on() {
    let child = identity();
    let host = host_with(&child, BASE).await;
    let first = first_hello(&host, &child).await;
    drop(first);
    let hello = async |adapters: &[&str]| {
        let runs = host.state.child_auto_runs();
        let mut ws = host.connect(Some(&child)).await;
        hello_with(&mut ws, adapters, ROOTS, &[]).await;
        hello_handled(&host, runs).await;
        ws
    };
    let setting = async |enabled: bool| {
        let runs = host.state.child_auto_runs();
        let body = Some(json!({"enabled": enabled}));
        call(&host, "PUT", "/admin/settings/child-auto-connections", body).await;
        runs
    };
    // 1 回欠けて印が付く。
    let ws = hello(&["agy-cli"]).await;
    assert_eq!(auto(&host).unwrap()["missing_providers"], json!(["claude"]));
    // off の間に戻った hello は保存されるだけ (印は動かない)。
    drop(ws);
    setting(false).await;
    let ws = hello(&["claude.agent-sdk", "agy-cli"]).await;
    assert_eq!(auto(&host).unwrap()["missing_providers"], json!(["claude"]));
    // on に戻すと、接続中の Child の保存済みの hello で印が外れる。
    let runs = setting(true).await;
    hello_handled(&host, runs).await;
    assert!(auto(&host).unwrap().get("missing_providers").is_none());
    // 次に 1 回欠けても消えない。
    drop(ws);
    let _ws = hello(&["agy-cli"]).await;
    assert!(has_connection(&host, "claude-child-win").await);
    host.finish().await;
}
