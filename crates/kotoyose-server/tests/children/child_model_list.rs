//! Host の subscription CLI 一覧が、Child の接続 (`on: child:<名前>`) にも広がる。
//! 偽 Child は `model_list` に決めた応答を返し、要求と cancel を数える。
use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use http_body_util::BodyExt;
use kotoyose_domain::{CliModel, ConfigV2};
use kotoyose_protocol::{
    Frame, MAX_MODEL_LIST_ENTRIES, MODEL_LIST_FEATURE, ModelListRequest, model_list_kinds,
};
use kotoyose_runtime::{
    AgentDriver, RuntimeError, TurnRequest, TurnStream, drivers::cli_models::CliListFailure,
};
use kotoyose_server::{AdminAuthConfig, AppState, build_router, child_hub::ChildHelloInfo};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;
use tower::ServiceExt;

const USER: &str = "kotoyose-service";
const PASS: &str = "test-token";
const CODEX_WIN: &str = "codex-win";

/// 偽 Child が返す終端フレーム。`None` は答えない。
type Reply = Option<(&'static str, Value)>;

/// Host 上の接続の偽 driver。
struct HostCli(Vec<CliModel>);

#[async_trait]
impl AgentDriver for HostCli {
    async fn run_turn(&self, _req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        Err(RuntimeError::ProviderError("not a turn driver".into()))
    }
    fn lists_cli_models(&self) -> bool {
        true
    }
    async fn list_cli_models(&self) -> Result<Vec<CliModel>, CliListFailure> {
        Ok(self.0.clone())
    }
}

struct FakeChild {
    reply: Arc<Mutex<Reply>>,
    requests: Arc<Mutex<Vec<Value>>>,
    cancels: Arc<Mutex<usize>>,
    /// 偽 Child が受け取った、`model_list` 以外のフレームの数。
    other: Arc<Mutex<usize>>,
    id: String,
}

impl FakeChild {
    fn requests(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
    fn respond(&self, reply: Reply) {
        *self.reply.lock().unwrap() = reply;
    }
}

fn models_reply(ids: &[&str]) -> Reply {
    Some((
        model_list_kinds::LIST_RESULT,
        json!({"models": ids.iter().map(|id| json!({"id": id, "label": id.to_uppercase()})).collect::<Vec<_>>()}),
    ))
}

fn error_reply(kind: &str) -> Reply {
    Some((model_list_kinds::LIST_ERROR, json!({"kind": kind})))
}

/// Child を接続し、`model_list` に `reply` で答える task を起こす。
fn connect(state: &Arc<AppState>, name: &str, features: &[&str], reply: Reply) -> FakeChild {
    let (tx, mut rx) = mpsc::channel::<Frame>(64);
    let id = state.child_hub.register_child_with_info(
        name,
        tx,
        Some(ChildHelloInfo {
            features: features.iter().map(|f| (*f).into()).collect(),
            ..ChildHelloInfo::default()
        }),
    );
    let child = FakeChild {
        reply: Arc::new(Mutex::new(reply)),
        requests: Arc::default(),
        cancels: Arc::default(),
        other: Arc::default(),
        id,
    };
    let (reply, requests, cancels, other) = (
        child.reply.clone(),
        child.requests.clone(),
        child.cancels.clone(),
        child.other.clone(),
    );
    let (hub, name) = (state.child_hub.clone(), name.to_owned());
    tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            match frame.kind.as_str() {
                model_list_kinds::LIST => {
                    requests.lock().unwrap().push(frame.payload.clone());
                    let answer = reply.lock().unwrap().clone();
                    if let Some((kind, payload)) = answer {
                        hub.handle_incoming_frame(
                            &name,
                            Frame {
                                stream: frame.stream,
                                kind: kind.into(),
                                payload,
                            },
                        )
                        .await
                        .unwrap();
                    }
                }
                model_list_kinds::LIST_CANCEL => *cancels.lock().unwrap() += 1,
                _ => {
                    // probe など別の要求には、すぐ error で答える (待たせない)。
                    *other.lock().unwrap() += 1;
                    let _ = hub
                        .handle_incoming_frame(
                            &name,
                            Frame {
                                stream: frame.stream,
                                kind: "error".into(),
                                payload: json!({"message": "not supported by the fake child"}),
                            },
                        )
                        .await;
                }
            }
        }
    });
    child
}

struct Harness {
    state: Arc<AppState>,
    app: axum::Router,
}

/// `connections` は YAML の `connections:` 配下 (接続の並び)。名前 `codex-host` の接続には偽 driver を付ける。
fn harness(connections: &str, host_models: &[&str]) -> Harness {
    let config = ConfigV2::from_yaml_str(&format!("version: 2\nconnections:\n{connections}"))
        .unwrap_or_else(|error| panic!("{error}"));
    let drivers: HashMap<String, Arc<dyn AgentDriver>> = HashMap::from([(
        "codex-host".to_owned(),
        Arc::new(HostCli(
            host_models
                .iter()
                .map(|id| CliModel {
                    id: (*id).into(),
                    label: None,
                })
                .collect(),
        )) as Arc<dyn AgentDriver>,
    )]);
    let state = AppState::with_drivers(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new(USER, Some(PASS.into())),
        None,
        drivers,
    );
    Harness {
        app: build_router(state.clone()),
        state,
    }
}

const ONLY_CHILD: &str =
    "  codex-win: {driver: codex, provider: codex, on: 'child:win', auth: {kind: subscription}}\n";

async fn call(app: &axum::Router, method: &str, path: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("http://localhost{path}"))
        .header(
            "authorization",
            format!("Basic {}", STANDARD.encode(format!("{USER}:{PASS}"))),
        )
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn listed(catalog: &Value, model_ref: &str) -> bool {
    catalog["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["model_ref"] == model_ref)
}

fn child_status(catalog: &Value) -> Value {
    catalog["model_sources"]["codex"]["children"][0].clone()
}

/// 裏の取得が終わるまで catalog を見る (catalog 自体は待たない)。
async fn wait_for(app: &axum::Router, done: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..100 {
        let (_, catalog) = call(app, "GET", "/admin/components/catalog").await;
        if done(&catalog) {
            return catalog;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("catalog never reached the expected state");
}

#[tokio::test]
async fn a_child_is_asked_and_its_models_join_the_host_ones_of_the_same_provider() {
    let f = harness(
        &format!(
            "  codex-host: {{driver: codex, provider: codex, on: local, auth: {{kind: subscription}}}}\n  cursor-win: {{driver: acp, provider: cursor-cli, on: 'child:win', auth: {{kind: subscription}}}}\n{ONLY_CHILD}"
        ),
        &["host-model"],
    );
    let win = connect(
        &f.state,
        "win",
        &[MODEL_LIST_FEATURE],
        models_reply(&["child-model"]),
    );
    let (status, body) = call(&f.app, "POST", "/admin/models/refresh").await;
    assert_eq!(status, StatusCode::OK);
    // 同じ provider (codex) は和集合。cursor は Child の分だけ。
    assert_eq!(body["providers"]["codex"], 2);
    assert_eq!(body["providers"]["cursor"], 1);
    assert_eq!(body["errors"], json!({}));
    // 要求は接続ごとに 1 回で、driver と provider を載せる。
    let mut requests = win.requests.lock().unwrap().clone();
    requests.sort_by_key(|request| request["driver"].as_str().unwrap().to_owned());
    assert_eq!(
        requests,
        [
            json!({"driver": "acp", "provider": "cursor-cli"}),
            json!({"driver": "codex", "provider": "codex"})
        ]
    );
    for request in &requests {
        serde_json::from_value::<ModelListRequest>(request.clone()).unwrap();
    }

    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    assert!(listed(&catalog, "codex/host-model"));
    assert!(listed(&catalog, "codex/child-model"));
    let source = &catalog["model_sources"]["codex"];
    assert_eq!(source["host"], true);
    assert_eq!(source["count"], 2);
    let child = child_status(&catalog);
    assert_eq!(child["child"], "win");
    assert_eq!(child["status"], "fetched");
    assert_eq!(child["count"], 1);
    assert!(child["fetched_at"].is_string());
}

#[tokio::test]
async fn a_child_without_the_feature_or_offline_is_never_asked() {
    let f = harness(ONLY_CHILD, &[]);
    // 接続していない。
    let (_, body) = call(&f.app, "POST", "/admin/models/refresh").await;
    assert_eq!(body["providers"], json!({}));
    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    assert_eq!(child_status(&catalog)["status"], "offline");

    // 接続しているが `model-list/1` が無い。何も送らない。
    let old = connect(&f.state, "win", &["files/1"], models_reply(&["x"]));
    let (_, body) = call(&f.app, "POST", "/admin/models/refresh").await;
    assert_eq!(body["providers"], json!({}));
    call(&f.app, "POST", "/admin/connections/refresh?async=true").await;
    call(&f.app, "POST", "/admin/connections/codex-win/refresh").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(child_status(&catalog)["status"], "unsupported");
    assert_eq!(old.requests(), 0);
    // probe など一覧以外の要求は届いてよい。`model_list` だけが無い。
}

#[tokio::test]
async fn results_survive_the_child_disconnecting_and_a_sync() {
    let f = harness(ONLY_CHILD, &[]);
    let win = connect(
        &f.state,
        "win",
        &[MODEL_LIST_FEATURE],
        models_reply(&["kept-model"]),
    );
    call(&f.app, "POST", "/admin/models/refresh").await;
    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    assert!(listed(&catalog, "codex/kept-model"));

    // Child が切れる。catalog の sync が走っても、取得済みの一覧は消えない。
    f.state.child_hub.disconnect("win", &win.id);
    for _ in 0..3 {
        let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
        assert!(listed(&catalog, "codex/kept-model"));
        let child = child_status(&catalog);
        assert_eq!(child["status"], "offline");
        assert_eq!(child["count"], 1);
        assert_eq!(catalog["model_sources"]["codex"]["source"], "cli");
    }
    assert_eq!(win.requests(), 1);

    // 設定から接続が無くなれば、結果も消える。
    f.state.config.write().await.connections.remove(CODEX_WIN);
    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    assert!(!listed(&catalog, "codex/kept-model"));
}

#[tokio::test]
async fn success_and_failure_are_cached_so_a_sync_does_not_ask_again() {
    let f = harness(ONLY_CHILD, &[]);
    let win = connect(
        &f.state,
        "win",
        &[MODEL_LIST_FEATURE],
        models_reply(&["m1"]),
    );
    // catalog を開くだけで、裏で 1 回だけ取りに行く。
    wait_for(&f.app, |catalog| listed(catalog, "codex/m1")).await;
    for _ in 0..3 {
        call(&f.app, "GET", "/admin/components/catalog").await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(win.requests(), 1);

    // 失敗した後は、最後に取れた一覧を残し、5 分は取り直さない。
    win.respond(error_reply("failed"));
    let (_, body) = call(&f.app, "POST", "/admin/models/refresh").await;
    assert_eq!(
        body["errors"],
        json!({CODEX_WIN: "CLI did not report its models"})
    );
    assert_eq!(win.requests(), 2);
    for _ in 0..3 {
        let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
        assert!(listed(&catalog, "codex/m1"));
        assert_eq!(child_status(&catalog)["status"], "failed");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(win.requests(), 2);
}

#[tokio::test]
async fn each_failure_kind_maps_to_the_host_classification() {
    for (reply, expected) in [
        (error_reply("unavailable"), "CLI could not be started"),
        (error_reply("failed"), "CLI did not report its models"),
        // 空の一覧は、Host の経路と同じく失敗。
        (
            Some((model_list_kinds::LIST_RESULT, json!({"models": []}))),
            "CLI did not report its models",
        ),
        (
            Some((
                model_list_kinds::LIST_RESULT,
                json!({"models": [{"id": ""}, {"id": "", "label": "blank"}]}),
            )),
            "CLI did not report its models",
        ),
        // 解釈できない payload・想定外の終端は failed。
        (
            Some((model_list_kinds::LIST_ERROR, json!({"kind": "weird"}))),
            "CLI did not report its models",
        ),
        (
            Some((model_list_kinds::LIST_RESULT, json!({"models": "no"}))),
            "CLI did not report its models",
        ),
        (
            Some(("error", json!({"message": "boom"}))),
            "CLI did not report its models",
        ),
    ] {
        let f = harness(ONLY_CHILD, &[]);
        connect(&f.state, "win", &[MODEL_LIST_FEATURE], reply.clone());
        let (_, body) = call(&f.app, "POST", "/admin/models/refresh").await;
        assert_eq!(body["errors"], json!({CODEX_WIN: expected}), "{reply:?}");
        let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
        let child = child_status(&catalog);
        assert_eq!(child["status"], "failed");
        assert_eq!(child["error"], expected);
        assert_eq!(
            catalog["model_sources"]["codex"]["error"], expected,
            "{reply:?}"
        );
        // 失敗は「未対応」の印を付けず、同梱の一覧のまま。
        assert_eq!(catalog["unsupported_models"], json!([]));
        assert_eq!(catalog["model_sources"]["codex"]["source"], "bundled");
    }
}

/// Child のポリシーで無効なだけなら、失敗として警告せず、Child アプリの未対応とも区別する。
#[tokio::test]
async fn a_cli_disabled_by_the_childs_policy_is_not_reported_as_a_failure() {
    let f = harness(ONLY_CHILD, &[]);
    let win = connect(
        &f.state,
        "win",
        &[MODEL_LIST_FEATURE],
        error_reply("unsupported"),
    );
    let (_, body) = call(&f.app, "POST", "/admin/models/refresh").await;
    assert_eq!(
        body["errors"],
        json!({CODEX_WIN: "CLI is disabled by the Child's policy"})
    );
    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    let child = child_status(&catalog);
    assert_eq!(child["status"], "policy_off");
    let source = &catalog["model_sources"]["codex"];
    assert_eq!(source["source"], "bundled");
    assert_eq!(source["error"], Value::Null);
    assert_eq!(catalog["unsupported_models"], json!([]));
    // 5 分は尋ね直さない。
    call(&f.app, "GET", "/admin/components/catalog").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(win.requests(), 1);
}

/// Child が切れている間に接続の他の項目を編集しても、保持している一覧は消えない。
#[tokio::test]
async fn editing_other_fields_of_a_disconnected_childs_connection_keeps_its_list() {
    let f = harness(ONLY_CHILD, &[]);
    let win = connect(
        &f.state,
        "win",
        &[MODEL_LIST_FEATURE],
        models_reply(&["kept"]),
    );
    call(&f.app, "POST", "/admin/models/refresh").await;
    f.state.child_hub.disconnect("win", &win.id);
    f.state
        .config
        .write()
        .await
        .connections
        .get_mut(CODEX_WIN)
        .unwrap()
        .show_quota = false;
    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    assert!(listed(&catalog, "codex/kept"));
    assert_eq!(child_status(&catalog)["count"], 1);
    // 一覧を決める provider を変えれば、別の接続として捨てる。
    f.state
        .config
        .write()
        .await
        .connections
        .get_mut(CODEX_WIN)
        .unwrap()
        .provider = Some("openai".into());
    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    assert!(!listed(&catalog, "codex/kept"));
}

#[tokio::test(start_paused = true)]
async fn a_child_that_does_not_answer_times_out_and_gets_a_cancel() {
    let f = harness(ONLY_CHILD, &[]);
    let win = connect(&f.state, "win", &[MODEL_LIST_FEATURE], None);
    let (_, body) = call(&f.app, "POST", "/admin/models/refresh").await;
    assert_eq!(
        body["errors"],
        json!({CODEX_WIN: "CLI timed out listing models"})
    );
    tokio::task::yield_now().await;
    assert_eq!(win.requests(), 1);
    assert_eq!(*win.cancels.lock().unwrap(), 1);
    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    let child = child_status(&catalog);
    assert_eq!(child["status"], "failed");
    assert_eq!(child["error"], "CLI timed out listing models");
}

#[tokio::test]
async fn a_child_that_leaves_mid_request_is_not_recorded_as_a_cli_failure() {
    let f = harness(ONLY_CHILD, &[]);
    let win = connect(&f.state, "win", &[MODEL_LIST_FEATURE], None);
    let refresh = {
        let app = f.app.clone();
        tokio::spawn(async move { call(&app, "POST", "/admin/models/refresh").await })
    };
    for _ in 0..100 {
        if win.requests() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    f.state.child_hub.disconnect("win", &win.id);
    let (_, body) = refresh.await.unwrap();
    // 切断は、キャッシュに失敗として残さない (次に接続したとき取り直す)。
    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    assert_eq!(child_status(&catalog)["status"], "offline");
    assert_eq!(child_status(&catalog)["error"], Value::Null);
    assert_eq!(body["providers"], json!({}));
    // 結果にならなかった対象は、失敗として報告しない。
    assert_eq!(body["errors"], json!({}));
}

#[tokio::test]
async fn an_oversized_reply_is_bounded_like_the_child_would() {
    let f = harness(ONLY_CHILD, &[]);
    let ids: Vec<String> = (0..MAX_MODEL_LIST_ENTRIES + 20)
        .map(|n| format!("m{n}"))
        .collect();
    let long = "x".repeat(1000);
    let mut models: Vec<Value> = ids.iter().map(|id| json!({"id": id})).collect();
    models.insert(0, json!({"id": ""}));
    models.insert(0, json!({"id": long}));
    connect(
        &f.state,
        "win",
        &[MODEL_LIST_FEATURE],
        Some((model_list_kinds::LIST_RESULT, json!({"models": models}))),
    );
    let (_, body) = call(&f.app, "POST", "/admin/models/refresh").await;
    assert_eq!(body["providers"]["codex"], MAX_MODEL_LIST_ENTRIES);
}

#[tokio::test]
async fn check_now_asks_the_child_again() {
    let f = harness(ONLY_CHILD, &[]);
    let win = connect(
        &f.state,
        "win",
        &[MODEL_LIST_FEATURE],
        models_reply(&["m1"]),
    );
    call(&f.app, "POST", "/admin/models/refresh").await;
    assert_eq!(win.requests(), 1);
    // Check all も Check now も、取得済みの Child の接続を取り直す。
    call(&f.app, "POST", "/admin/connections/refresh?async=true").await;
    for _ in 0..100 {
        if win.requests() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(win.requests(), 2);
    call(&f.app, "POST", "/admin/connections/codex-win/refresh").await;
    for _ in 0..100 {
        if win.requests() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(win.requests(), 3);
}

#[tokio::test]
async fn provider_rows_report_the_child_list_state() {
    let f = harness(ONLY_CHILD, &[]);
    let (_, rows) = call(&f.app, "GET", "/admin/connections?cached=true").await;
    let row = rows["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == CODEX_WIN)
        .unwrap();
    assert_eq!(row["model_list"]["status"], "offline");
    assert_eq!(row["model_list"]["child"], "win");
}
