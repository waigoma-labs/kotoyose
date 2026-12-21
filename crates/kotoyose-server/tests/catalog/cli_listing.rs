//! subscription CLI のモデル一覧: 取得・合流・未対応の印・選択肢からの除外・失敗時の保持。
use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use http_body_util::BodyExt;
use kotoyose_domain::{CliModel, ConfigV2};
use kotoyose_runtime::{
    AgentDriver, RuntimeError, TurnRequest, TurnStream, drivers::cli_models::CliListFailure,
};
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tower::ServiceExt;

const USER: &str = "kotoyose-service";
const PASS: &str = "test-token";

type Reply = Result<Vec<CliModel>, CliListFailure>;

struct FakeCli {
    calls: Arc<AtomicUsize>,
    reply: Arc<Mutex<Reply>>,
}

#[async_trait]
impl AgentDriver for FakeCli {
    async fn run_turn(&self, _req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        Err(RuntimeError::ProviderError("not a turn driver".into()))
    }
    fn lists_cli_models(&self) -> bool {
        true
    }
    async fn list_cli_models(&self) -> Reply {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.reply.lock().unwrap().clone()
    }
}

fn model(id: &str, label: &str) -> CliModel {
    CliModel {
        id: id.into(),
        label: Some(label.into()),
    }
}

struct Fixture {
    app: axum::Router,
    calls: Arc<AtomicUsize>,
    reply: Arc<Mutex<Reply>>,
}

fn fixture(on: &str, reply: Reply) -> Fixture {
    let config = ConfigV2::from_yaml_str(&format!(
        "version: 2\nconnections:\n  codex-cli: {{driver: codex, provider: codex, on: '{on}', auth: {{kind: subscription, config_dir: '~/codex-home'}}}}\naliases:\n  luna: {{connection: codex-cli, model: gpt-6-luna, place: '{on}'}}\n"
    ))
    .unwrap_or_else(|error| panic!("{error}"));
    let calls = Arc::new(AtomicUsize::new(0));
    let reply = Arc::new(Mutex::new(reply));
    let driver: Arc<dyn AgentDriver> = Arc::new(FakeCli {
        calls: calls.clone(),
        reply: reply.clone(),
    });
    let state = AppState::with_drivers(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new(USER, Some(PASS.into())),
        None,
        HashMap::from([("codex-cli".to_owned(), driver)]),
    );
    Fixture {
        app: build_router(state),
        calls,
        reply,
    }
}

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

fn find<'a>(catalog: &'a Value, key: &str, model_ref: &str) -> Option<&'a Value> {
    catalog[key]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model_ref"] == model_ref)
}

fn astra_and_sol() -> Reply {
    Ok(vec![
        model("gpt-6.3-astra", "GPT-6.3-Astra"),
        model("gpt-6.2-sol", "GPT-6.2-Sol"),
    ])
}

#[tokio::test]
async fn refresh_merges_marks_and_excludes_unsupported_from_the_pickers() {
    let f = fixture("local", astra_and_sol());
    let (status, body) = call(&f.app, "POST", "/admin/models/refresh").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["providers"], json!({"codex": 2}));
    assert_eq!(body["errors"], json!({}));

    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    let astra = find(&catalog, "models", "codex/gpt-6.3-astra").expect("discovered");
    assert_eq!(astra["sources"], json!(["cli"]));
    assert_eq!(astra["label"], "GPT-6.3-Astra");
    // 同梱の gpt-6-luna は一覧に無いので、選択肢から外れて unsupported_models に移る。
    assert!(find(&catalog, "models", "codex/gpt-6-luna").is_none());
    let luna = find(&catalog, "unsupported_models", "codex/gpt-6-luna").unwrap();
    assert_eq!(luna["supported"], false);
    // それを指す alias は読み込めたままで、警告が付く。
    let alias = catalog["aliases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "luna")
        .unwrap();
    assert!(alias["model_warning"].is_string());
    let source = &catalog["model_sources"]["codex"];
    assert_eq!(source["source"], "cli");
    assert_eq!(source["count"], 2);
    assert!(source["fetched_at"].is_string());
    assert!(source["error"].is_null());
}

#[tokio::test]
async fn a_later_failure_keeps_the_last_good_list_and_clears_the_marks() {
    let f = fixture("local", astra_and_sol());
    call(&f.app, "POST", "/admin/models/refresh").await;
    *f.reply.lock().unwrap() = Err(CliListFailure::TimedOut);
    let (_, body) = call(&f.app, "POST", "/admin/models/refresh").await;
    assert_eq!(
        body["errors"],
        json!({"codex-cli": "CLI timed out listing models"})
    );

    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    // 失敗の間は不明: 何も未対応にしないが、取れていた分は残る。
    assert!(find(&catalog, "unsupported_models", "codex/gpt-6-luna").is_none());
    assert!(find(&catalog, "models", "codex/gpt-6-luna").is_some());
    assert!(find(&catalog, "models", "codex/gpt-6.3-astra").is_some());
    let source = &catalog["model_sources"]["codex"];
    assert_eq!(source["source"], "cli");
    assert_eq!(source["error"], "CLI timed out listing models");
}

#[tokio::test]
async fn a_first_fetch_that_fails_marks_nothing_and_reports_the_bundled_source() {
    let f = fixture("local", Err(CliListFailure::Unavailable));
    let (_, body) = call(&f.app, "POST", "/admin/models/refresh").await;
    assert_eq!(
        body["errors"],
        json!({"codex-cli": "CLI could not be started"})
    );
    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    assert_eq!(catalog["unsupported_models"], json!([]));
    assert!(find(&catalog, "models", "codex/gpt-6-luna").is_some());
    assert_eq!(catalog["model_sources"]["codex"]["source"], "bundled");
    assert!(!body.to_string().contains("secret"));
}

#[tokio::test]
async fn a_model_that_disappears_stays_listed_as_unsupported_with_its_last_seen_time() {
    let f = fixture("local", astra_and_sol());
    call(&f.app, "POST", "/admin/models/refresh").await;
    *f.reply.lock().unwrap() = Ok(vec![model("gpt-6.3-astra", "GPT-6.3-Astra")]);
    call(&f.app, "POST", "/admin/models/refresh").await;
    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    let sol = find(&catalog, "unsupported_models", "codex/gpt-6.2-sol").unwrap();
    assert!(sol["last_seen"].is_string());
    assert!(find(&catalog, "models", "codex/gpt-6.2-sol").is_none());
}

#[tokio::test]
async fn a_child_connection_is_not_fetched_while_its_child_is_offline() {
    let f = fixture("child:win", astra_and_sol());
    let (_, body) = call(&f.app, "POST", "/admin/models/refresh").await;
    assert_eq!(body["providers"], json!({}));
    call(&f.app, "GET", "/admin/components/catalog").await;
    // Host の driver は Child の接続には使わない。
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
    let source = &catalog["model_sources"]["codex"];
    assert_eq!(source["host"], false);
    assert_eq!(source["source"], "bundled");
    assert_eq!(source["children"][0]["child"], "win");
    assert_eq!(source["children"][0]["status"], "offline");
    assert_eq!(catalog["unsupported_models"], json!([]));
}

#[tokio::test]
async fn catalog_fetches_in_the_background_once_and_provider_recheck_refreshes() {
    let f = fixture("local", astra_and_sol());
    call(&f.app, "GET", "/admin/components/catalog").await;
    for _ in 0..40 {
        let (_, catalog) = call(&f.app, "GET", "/admin/components/catalog").await;
        if find(&catalog, "models", "codex/gpt-6.3-astra").is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(f.calls.load(Ordering::SeqCst), 1);
    // Check now は、同じ接続の一覧を裏で取り直す。
    call(&f.app, "POST", "/admin/connections/codex-cli/refresh").await;
    for _ in 0..40 {
        if f.calls.load(Ordering::SeqCst) >= 2 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("recheck did not refresh the list");
}
