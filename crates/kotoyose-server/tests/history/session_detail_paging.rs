//! 管理用の会話詳細の分割 (limit / before)、totals、in_totals、first_turn を、メモリと PostgreSQL で確かめる。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行する。
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use kotoyose_domain::ConfigV2;
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::{InteractionEventRow, InteractionRecord, StoragePool, init_schema};
use serde_json::{Value, json};
use tower::ServiceExt;

const USER: &str = "kotoyose-service";
const PASS: &str = "test-token";

fn app_state(pool: StoragePool) -> Arc<AppState> {
    AppState::new(
        ConfigV2::default(),
        None,
        pool,
        AdminAuthConfig::new(USER, Some(PASS.into())),
        None,
    )
}

/// メモリは常に、PostgreSQL は使い捨て DB が指定されているときだけ。
async fn each_backend(test: impl AsyncFn(Arc<AppState>, String)) {
    let prefix = format!("t{}", uuid::Uuid::new_v4().simple());
    test(app_state(StoragePool::memory()), prefix).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        init_schema(&pool).await.unwrap();
        let prefix = format!("t{}", uuid::Uuid::new_v4().simple());
        test(app_state(pool.clone().into()), prefix.clone()).await;
        sqlx::query("DELETE FROM kotoyose.interactions WHERE conversation_key LIKE $1")
            .bind(format!("{prefix}%"))
            .execute(&pool)
            .await
            .unwrap();
    }
}

fn admin(path: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(format!("http://localhost{path}"))
        .header(
            "authorization",
            format!("Basic {}", STANDARD.encode(format!("{USER}:{PASS}"))),
        )
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1")
        .body(Body::empty())
        .expect("request")
}

async fn get(app: &axum::Router, path: &str) -> (StatusCode, Value) {
    let response: Response<Body> = app.clone().oneshot(admin(path)).await.expect("router");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// `count` ターンを作る。最後の 1 件は `finish_last` が false なら進行中のまま。
async fn seed(state: &AppState, key: &str, count: i64, finish_last: bool) -> Vec<i64> {
    let base = Utc::now() - Duration::hours(1);
    let mut ids = Vec::new();
    for at in 0..count {
        let id = state
            .sessions
            .record_received(InteractionRecord {
                conversation_key: Some(key.into()),
                api_key_name: Some("admin".into()),
                received_at: base + Duration::seconds(at),
                prompt: format!("prompt {at}"),
                model: "m".into(),
                ..InteractionRecord::default()
            })
            .await
            .expect("record");
        let rows = [
            (
                "tool_call",
                json!({"type":"tool_call","id":"a","name":"Read","kind":"read","title":"Read","status":"running"}),
            ),
            (
                "usage",
                json!({"type":"usage","prompt_tokens":10 * (at + 1),"completion_tokens":1,
                             "cache_read_tokens":0,"cache_write_tokens":0,"cost_usd":null}),
            ),
        ];
        for (seq, (kind, payload)) in rows.into_iter().enumerate() {
            state
                .sessions
                .append_event(InteractionEventRow {
                    id: 0,
                    interaction_id: id,
                    seq: seq as i32,
                    ts: base + Duration::seconds(at),
                    kind: kind.into(),
                    tool_name: None,
                    summary: None,
                    payload: Some(payload),
                })
                .await
                .expect("event");
        }
        if finish_last || at < count - 1 {
            state
                .sessions
                .record_completed(id, "ok", None, None)
                .await
                .expect("complete");
        }
        ids.push(id);
    }
    ids
}

fn turn_ids(body: &Value) -> Vec<i64> {
    body["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|turn| turn["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn detail_pages_totals_and_first_turn() {
    each_backend(async |state, key| {
        let app = build_router(state.clone());
        let ids = seed(&state, &key, 5, false).await;

        // limit なしは全件 (従来どおり)。ページ用の項目は付くが、手前は無い。
        let (status, full) = get(&app, &format!("/admin/sessions/{key}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(turn_ids(&full), ids);
        assert_eq!(full["has_older"], false);
        assert_eq!(full["older_cursor"], Value::Null);
        assert_eq!(full["first_turn"], Value::Null);
        assert_eq!(full["turn_total"], 5);
        // 進行中の最後の 1 件は合計に入らず、各ターンの in_totals で分かる。
        let flags: Vec<_> = full["turns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|turn| turn["in_totals"].as_bool().unwrap())
            .collect();
        assert_eq!(flags, [true, true, true, true, false]);
        assert_eq!(full["totals"]["turns"], 4);
        assert_eq!(full["totals"]["steps"], 4);
        assert_eq!(full["totals"]["prompt_tokens"], 10 + 20 + 30 + 40);
        assert_eq!(full["totals"]["total_tokens"], 10 + 20 + 30 + 40 + 4);
        // 終了したターンは要約を持ち、進行中のターンは持たない (キーごと出ない)。
        assert_eq!(full["turns"][0]["turn_summary"]["steps"], 1);
        assert_eq!(
            full["turns"][0]["turn_summary"]["usage"]["prompt_tokens"],
            10
        );
        assert!(full["turns"][4].get("turn_summary").is_none());

        // 最新 2 件。has_older のときだけ first_turn が付き、記録そのまま (prompt も全文)。
        let (status, latest) = get(&app, &format!("/admin/sessions/{key}?limit=2")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(turn_ids(&latest), ids[3..]);
        assert_eq!(latest["has_older"], true);
        assert_eq!(latest["older_cursor"], ids[3]);
        assert_eq!(latest["turn_total"], 5);
        assert_eq!(latest["totals"], full["totals"]);
        assert_eq!(latest["first_turn"]["id"], ids[0]);
        assert_eq!(latest["first_turn"]["prompt"], "prompt 0");
        assert_eq!(latest["first_turn"]["model"], "m");
        assert_eq!(latest["first_turn"]["turn_summary"]["steps"], 1);
        assert_eq!(latest["title"], full["title"]);

        // cursor で古い側へ。
        let (_, middle) = get(
            &app,
            &format!("/admin/sessions/{key}?limit=2&before={}", ids[3]),
        )
        .await;
        assert_eq!(turn_ids(&middle), ids[1..3]);
        assert_eq!(middle["older_cursor"], ids[1]);
        let (_, oldest) = get(
            &app,
            &format!("/admin/sessions/{key}?limit=2&before={}", ids[1]),
        )
        .await;
        assert_eq!(turn_ids(&oldest), ids[..1]);
        assert_eq!(oldest["has_older"], false);
        assert_eq!(oldest["older_cursor"], Value::Null);
        assert_eq!(oldest["first_turn"], Value::Null);
        assert_eq!(oldest["totals"], full["totals"]);
    })
    .await;
}

#[tokio::test]
async fn detail_rejects_bad_limit_and_unknown_cursor() {
    each_backend(async |state, key| {
        let app = build_router(state.clone());
        let ids = seed(&state, &key, 3, true).await;
        let other = format!("{key}-other");
        let foreign = seed(&state, &other, 1, true).await;

        for limit in [0, 201] {
            let (status, _) = get(&app, &format!("/admin/sessions/{key}?limit={limit}")).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "limit={limit}");
        }
        let (status, _) = get(&app, &format!("/admin/sessions/{key}?limit=200")).await;
        assert_eq!(status, StatusCode::OK);

        // 見つからない id と、別の会話の id は 400。
        for before in [999_999_999, foreign[0]] {
            let (status, _) = get(
                &app,
                &format!("/admin/sessions/{key}?limit=2&before={before}"),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "before={before}");
        }
        let (status, _) = get(&app, &format!("/admin/sessions/{key}?before=abc")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        // 正しい cursor は通る。
        let (status, body) = get(
            &app,
            &format!("/admin/sessions/{key}?limit=1&before={}", ids[2]),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(turn_ids(&body), ids[1..2]);
    })
    .await;
}

#[tokio::test]
async fn empty_conversation_keeps_the_same_shape() {
    each_backend(async |state, key| {
        let app = build_router(state);
        let (status, body) = get(&app, &format!("/admin/sessions/{key}?limit=5")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["turns"], json!([]));
        assert_eq!(body["has_older"], false);
        assert_eq!(body["older_cursor"], Value::Null);
        assert_eq!(body["turn_total"], 0);
        assert_eq!(body["first_turn"], Value::Null);
        assert_eq!(body["totals"]["turns"], 0);
        assert_eq!(body["totals"]["steps"], 0);
        assert_eq!(body["totals"]["total_tokens"], Value::Null);
    })
    .await;
}
