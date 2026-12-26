#[allow(dead_code)]
mod support;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::Response,
    routing::get,
};
use kotoyose_sources::{
    LocalReader, SourceClient,
    check::CheckMemo,
    error::{SourceError, Token},
    model::*,
    tree::{FileTree, Skipped},
};
use serde_json::json;
use support::FakeUpstream;

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct NoLocal;

#[async_trait]
impl LocalReader for NoLocal {
    async fn read(&self, _: &str) -> Result<(FileTree, Vec<Skipped>), SourceError> {
        Err(SourceError::Invalid("no local".into()))
    }
}

type Counts = Arc<Mutex<HashMap<String, usize>>>;

async fn count(State(counts): State<Counts>, request: Request, next: Next) -> Response {
    *counts
        .lock()
        .unwrap()
        .entry(request.uri().path().to_owned())
        .or_default() += 1;
    next.run(request).await
}

fn counted(router: Router) -> (Router, Counts) {
    let counts = Counts::default();
    let router = router.layer(middleware::from_fn_with_state(counts.clone(), count));
    (router, counts)
}

fn hits(counts: &Counts, path: &str) -> usize {
    counts.lock().unwrap().get(path).copied().unwrap_or(0)
}

fn total(counts: &Counts) -> usize {
    counts.lock().unwrap().values().sum()
}

fn healthy() -> Router {
    Router::new()
        .route(
            "/github/repos/o/r",
            get(|| async { Json(json!({"default_branch": "main"})) }),
        )
        .route(
            "/github/repos/o/r/git/ref/heads/main",
            get(|| async { Json(json!({"object": {"sha": SHA}})) }),
        )
        .route(
            "/github/repos/o/r/contents/.claude-plugin/marketplace.json",
            get(|| async {
                Json(json!({"name":"catalog","plugins":[{"name":"plugin","source":"./folder"}]}))
            }),
        )
        .route(
            &format!("/github/repos/o/r/commits/{SHA}"),
            get(|| async { SHA }),
        )
        .route(
            &format!("/github/repos/o/r/compare/{SHA}...{SHA}"),
            get(|| async { Json(json!({"ahead_by": 0, "files": []})) }),
        )
}

fn catalog_spec() -> GithubSpec {
    GithubSpec {
        repo: "o/r".into(),
        path: None,
        reference: None,
        token_secret: None,
    }
}

fn record(origin: SourceSpec, provenance: Provenance) -> SourceRecord {
    SourceRecord {
        id: "test".into(),
        origin,
        provenance,
        items: vec![],
        drafts: vec![],
        last_check: None,
        inspection: None,
        declined: Default::default(),
    }
}

async fn marketplace_record(client: &SourceClient) -> SourceRecord {
    let origin = SourceSpec::Marketplace(MarketplaceSpec {
        catalog: CatalogLocation::Github(catalog_spec()),
        plugin: "plugin".into(),
    });
    let resolved = client.resolve(&origin, None, &NoLocal).await.unwrap();
    record(
        origin,
        Provenance::Imported {
            resolved,
            installed_at: chrono::Utc::now(),
        },
    )
}

fn branch_record() -> SourceRecord {
    record(
        SourceSpec::Github(catalog_spec()),
        Provenance::Imported {
            resolved: Resolved {
                concrete: SourceSpec::Github(catalog_spec()),
                pin: Pin::Github {
                    sha: SHA.into(),
                    tracking: GithubTracking::Branch {
                        name: "main".into(),
                    },
                },
                catalog_pin: None,
            },
            installed_at: chrono::Utc::now(),
        },
    )
}

#[tokio::test]
async fn marketplaces_sharing_a_catalog_fetch_it_once_per_memo() {
    let (router, counts) = counted(healthy());
    let server = FakeUpstream::start(router).await;
    let client = SourceClient::new(server.endpoints());
    let record = marketplace_record(&client).await;

    counts.lock().unwrap().clear();
    let memo = CheckMemo::new();
    for _ in 0..2 {
        let state = client.check_with(&record, None, &NoLocal, &memo).await;
        assert_eq!(state, UpdateState::UpToDate);
    }
    assert_eq!(hits(&counts, "/github/repos/o/r"), 1);
    assert_eq!(hits(&counts, "/github/repos/o/r/git/ref/heads/main"), 1);
    assert_eq!(
        hits(
            &counts,
            "/github/repos/o/r/contents/.claude-plugin/marketplace.json"
        ),
        1
    );

    // 使い捨てのメモ (単発の確認) では毎回取得する。
    counts.lock().unwrap().clear();
    for _ in 0..2 {
        client.check(&record, None, &NoLocal).await;
    }
    assert_eq!(hits(&counts, "/github/repos/o/r"), 2);
    assert_eq!(hits(&counts, "/github/repos/o/r/git/ref/heads/main"), 2);
}

#[tokio::test]
async fn branch_head_is_fetched_once_for_records_tracking_the_same_branch() {
    let (router, counts) = counted(healthy());
    let server = FakeUpstream::start(router).await;
    let client = SourceClient::new(server.endpoints());
    let record = branch_record();

    let memo = CheckMemo::new();
    for _ in 0..2 {
        client.check_with(&record, None, &NoLocal, &memo).await;
    }
    assert_eq!(hits(&counts, "/github/repos/o/r/git/ref/heads/main"), 1);
    assert_eq!(
        hits(&counts, &format!("/github/repos/o/r/compare/{SHA}...{SHA}")),
        2
    );
}

#[tokio::test]
async fn different_tokens_do_not_share_memo_entries() {
    let (router, counts) = counted(healthy());
    let server = FakeUpstream::start(router).await;
    let client = SourceClient::new(server.endpoints());
    let record = branch_record();

    let memo = CheckMemo::new();
    let (a, b) = (Token::new("token-a".into()), Token::new("token-b".into()));
    client.check_with(&record, Some(&a), &NoLocal, &memo).await;
    client.check_with(&record, Some(&b), &NoLocal, &memo).await;
    client.check_with(&record, None, &NoLocal, &memo).await;
    client.check_with(&record, Some(&a), &NoLocal, &memo).await;
    assert_eq!(hits(&counts, "/github/repos/o/r/git/ref/heads/main"), 3);
}

#[tokio::test]
async fn failures_are_memoized_without_leaking_the_token() {
    let (router, counts) = counted(
        Router::new()
            .fallback(|| async { (StatusCode::FORBIDDEN, [("x-ratelimit-remaining", "0")]) }),
    );
    let server = FakeUpstream::start(router).await;
    let client = SourceClient::new(server.endpoints());
    let record = branch_record();

    let memo = CheckMemo::new();
    let token = Token::new("super-secret".into());
    let first = client
        .check_with(&record, Some(&token), &NoLocal, &memo)
        .await;
    let second = client
        .check_with(&record, Some(&token), &NoLocal, &memo)
        .await;
    assert_eq!(total(&counts), 1);
    assert_eq!(first, second);
    assert!(matches!(&second, UpdateState::Unknown { reason }
        if reason.contains("rate limited") && !reason.contains("super-secret")));
    // 取り出したエラーの伏せ字処理は check.rs の単体テストで確かめる。
}
