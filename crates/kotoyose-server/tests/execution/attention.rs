//! `GET /admin/chat/attention` と `POST /admin/chat/seen`: 承認・質問・未読の数と、既読の位置の進め方。
//! メモリ版で HTTP の形・認証・CSRF を確かめる (PostgreSQL との同等性は storage の試験で見る)。
use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use kotoyose_domain::{
    Alias, ApprovalQuestion, AuthConfig, ConfigV2, Connection, DataPolicy, Driver, QuestionOption,
    TurnEvent, approval::PresetId,
};
use kotoyose_runtime::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::{InteractionRecord, StoragePool};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tower::ServiceExt;

/// モデル名で振る舞いが決まる driver。`ask` は承認、`question` は質問を出して答えを待つ。
struct Scripted;

#[async_trait]
impl AgentDriver for Scripted {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let model = req.model.clone();
        let approvals = req.approvals.clone();
        Ok(Box::pin(async_stream::stream! {
            match (model.as_str(), approvals) {
                ("ask", Some(approvals)) => {
                    let (event, pending) = approvals.request("tool", "Run ls", "execute").unwrap();
                    yield event;
                    let _ = pending.wait().await;
                }
                ("question", Some(approvals)) => {
                    let questions = vec![ApprovalQuestion {
                        id: "pick".into(),
                        question: "Which?".into(),
                        options: ["A", "B"]
                            .map(|label| QuestionOption { label: label.into(), description: String::new() })
                            .into(),
                        ..Default::default()
                    }];
                    let (event, pending) = approvals.request_questions("q", "Question", questions).unwrap();
                    yield event;
                    let _ = pending.wait_answer().await;
                }
                ("fail", _) => {
                    yield TurnEvent::Error { code: "internal".into(), message: "boom".into(), retryable: false };
                    return;
                }
                _ => {}
            }
            yield TurnEvent::Done { runtime_session_id: None, finish_reason: "stop".into() };
        }))
    }
}

fn config() -> ConfigV2 {
    let mut config = ConfigV2::default();
    config.connections.insert(
        "claude".into(),
        Connection {
            driver: Driver::Claude,
            auth: AuthConfig::Subscription {
                config_dir: None,
                home: None,
            },
            on: kotoyose_domain::Placement::Local,
            provider: None,
            data_policy: DataPolicy::NoTraining,
            show_quota: false,
            artifacts: false,
            env: Default::default(),
        },
    );
    for model in ["ask", "question", "ok", "fail"] {
        config.aliases.insert(
            model.into(),
            Alias {
                connection: "claude".into(),
                model: model.into(),
                approval_preset: Some(PresetId::AskAll),
                ..Alias::default()
            },
        );
    }
    config.validate().expect("fixture config");
    config
}

fn app_with(auth: AdminAuthConfig) -> (Router, Arc<AppState>) {
    let drivers: HashMap<String, Arc<dyn AgentDriver>> =
        HashMap::from([("claude".into(), Arc::new(Scripted) as Arc<dyn AgentDriver>)]);
    let state = AppState::with_drivers(config(), None, StoragePool::memory(), auth, None, drivers);
    (build_router(state.clone()), state)
}

fn app() -> (Router, Arc<AppState>) {
    app_with(AdminAuthConfig::new("admin", None))
}

fn request(method: &str, path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(format!("http://localhost{path}"))
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("request")
}

fn detached(model: &str, conversation: &str) -> Request<Body> {
    let mut request = request(
        "POST",
        "/admin/chat/completions",
        json!({"model": model, "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
    );
    for (name, value) in [
        ("x-conversation-key", conversation),
        ("x-kotoyose-detach", "1"),
        ("x-kotoyose-events", "1"),
        ("x-kotoyose-approvals", "1"),
    ] {
        request.headers_mut().insert(name, value.parse().unwrap());
    }
    request
}

async fn send(app: &Router, request: Request<Body>) -> axum::response::Response {
    app.clone().oneshot(request).await.expect("router")
}

async fn json_body(response: axum::response::Response) -> Value {
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

async fn attention(app: &Router) -> Value {
    let response = send(app, request("GET", "/admin/chat/attention", json!({}))).await;
    assert_eq!(response.status(), StatusCode::OK);
    json_body(response).await
}

/// 条件を満たす応答が返るまで待つ。
async fn attention_where(app: &Router, ready: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..200 {
        let body = attention(app).await;
        if ready(&body) {
            return body;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("attention never became ready: {}", attention(app).await);
}

fn counts(body: &Value) -> [i64; 4] {
    ["approvals", "questions", "unread", "total"].map(|name| body["counts"][name].as_i64().unwrap())
}

fn item<'a>(body: &'a Value, kind: &str) -> &'a Value {
    body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind} item in {body}"))
}

async fn seen(app: &Router, key: &str, id: i64) -> axum::response::Response {
    send(
        app,
        request(
            "POST",
            "/admin/chat/seen",
            json!({"conversation_key": key, "interaction_id": id}),
        ),
    )
    .await
}

#[tokio::test]
async fn approvals_questions_and_unread_are_counted_together() {
    let (app, _state) = app();
    // 最初の呼び出しが未読の基準になる。
    let empty = attention(&app).await;
    assert_eq!(counts(&empty), [0, 0, 0, 0]);
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["conversations"], json!({}));
    assert_eq!(empty["running"], 0);
    assert_eq!(empty["limits"], json!({}));

    for (model, conversation) in [("ask", "needs-approval"), ("question", "needs-answer")] {
        assert_eq!(
            send(&app, detached(model, conversation)).await.status(),
            StatusCode::OK
        );
    }
    let waiting = attention_where(&app, |body| counts(body)[3] == 2).await;
    assert_eq!(counts(&waiting), [1, 1, 0, 2]);
    // 回答を待っている間も、turn は終わっていない。
    assert_eq!(waiting["running"], 2);
    let approval = item(&waiting, "approval");
    assert_eq!(approval["conversation_key"], "needs-approval");
    assert_eq!(approval["title"], "Run ls");
    assert!(
        approval["turn_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    assert!(
        approval["request_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    assert!(approval["interaction_id"].as_i64().unwrap() > 0);
    let question = item(&waiting, "question");
    assert_eq!(question["conversation_key"], "needs-answer");
    assert_eq!(
        waiting["conversations"]["needs-approval"],
        json!({"approvals": 1, "questions": 0, "unread": 0})
    );
    assert_eq!(
        waiting["conversations"]["needs-answer"],
        json!({"approvals": 0, "questions": 1, "unread": 0})
    );

    // 承認すると turn が終わり、その会話は未読として数えられる (承認の分は減る)。
    let id = approval["request_id"].as_str().unwrap();
    let decided = send(
        &app,
        request(
            "POST",
            &format!("/admin/chat/approvals/{id}"),
            json!({"decision": "allow_once"}),
        ),
    )
    .await;
    assert_eq!(decided.status(), StatusCode::OK);
    let after = attention_where(&app, |body| counts(body)[2] == 1).await;
    assert_eq!(counts(&after), [0, 1, 1, 2]);
    assert_eq!(after["running"], 1);
    let unread = item(&after, "unread");
    assert_eq!(unread["conversation_key"], "needs-approval");
    assert_eq!(unread["status"], "completed");
    assert_eq!(unread["unread_turns"], 1);
    assert!(unread["finished_at"].is_string());
    assert_eq!(
        after["conversations"]["needs-approval"],
        json!({"approvals": 0, "questions": 0, "unread": 1})
    );

    // 既読にすると、数が減る。応答は丸めた後の位置。
    let interaction = unread["interaction_id"].as_i64().unwrap();
    let response = seen(&app, "needs-approval", interaction).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        json_body(response).await,
        json!({"conversation_key": "needs-approval", "seen_interaction_id": interaction})
    );
    assert_eq!(counts(&attention(&app).await), [0, 1, 0, 1]);
}

#[tokio::test]
async fn a_failed_turn_is_unread_and_an_older_seen_never_moves_it_back() {
    let (app, _state) = app();
    attention(&app).await;
    for conversation in ["done", "failed"] {
        let model = if conversation == "failed" {
            "fail"
        } else {
            "ok"
        };
        send(&app, detached(model, conversation)).await;
    }
    let body = attention_where(&app, |body| counts(body)[2] == 2).await;
    assert_eq!(counts(&body), [0, 0, 2, 2]);
    assert_eq!(
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| (
                item["conversation_key"].as_str().unwrap(),
                item["status"].as_str().unwrap()
            ))
            .collect::<Vec<_>>(),
        // 新しい順。
        vec![("failed", "failed"), ("done", "completed")]
    );
    let done = item_for(&body, "done");
    assert_eq!(seen(&app, "done", done).await.status(), StatusCode::OK);
    // 古い端末が小さい位置を送っても、既読は戻らない。
    let response = seen(&app, "done", 1).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json_body(response).await["seen_interaction_id"], done);
    assert_eq!(counts(&attention(&app).await), [0, 0, 1, 1]);
}

fn item_for(body: &Value, conversation: &str) -> i64 {
    body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["conversation_key"] == conversation)
        .unwrap()["interaction_id"]
        .as_i64()
        .unwrap()
}

#[tokio::test]
async fn delegated_children_and_other_owners_are_not_counted() {
    let (app, state) = app();
    attention(&app).await;
    let add = |owner: &'static str, key: &'static str, metadata: Value| {
        let sessions = state.sessions.clone();
        async move {
            let id = sessions
                .record_received(InteractionRecord {
                    conversation_key: Some(key.into()),
                    runtime_session_id: Some(format!("rt-{key}")),
                    model: "m".into(),
                    api_key_name: Some(owner.into()),
                    metadata,
                    ..Default::default()
                })
                .await
                .unwrap();
            sessions
                .record_completed(id, "ok", None, None)
                .await
                .unwrap();
        }
    };
    // 委譲の子 (`agent_origin = "subagent"`) と、別の持ち主 (API キー) の会話は数えない。
    add(
        "admin",
        "child",
        json!({"agent_origin": "subagent", "parent_conversation_key": "p"}),
    )
    .await;
    add("some-api-key", "client", json!({})).await;
    add("admin", "mine", json!({})).await;
    let body = attention(&app).await;
    assert_eq!(counts(&body), [0, 0, 1, 1]);
    assert_eq!(item(&body, "unread")["conversation_key"], "mine");
}

#[tokio::test]
async fn seen_validates_its_input_and_the_conversation() {
    let (app, _state) = app();
    for body in [
        json!({"conversation_key": "", "interaction_id": 1}),
        json!({"conversation_key": "  ", "interaction_id": 1}),
        json!({"conversation_key": "c", "interaction_id": 0}),
        json!({"conversation_key": "c", "interaction_id": -3}),
    ] {
        let response = send(&app, request("POST", "/admin/chat/seen", body.clone())).await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body}"
        );
    }
    // 存在しない会話は 404 (孤児の既読を作らない)。
    assert_eq!(
        seen(&app, "missing", 1).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn both_endpoints_require_admin_and_seen_requires_csrf() {
    let (app, _state) = app_with(AdminAuthConfig::new("admin", Some("test-token".into())));
    let bare = |method: &str, path: &str, body: &str| {
        Request::builder()
            .method(method)
            .uri(format!("http://localhost{path}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap()
    };
    assert_eq!(
        send(&app, bare("GET", "/admin/chat/attention", ""))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            bare(
                "POST",
                "/admin/chat/seen",
                r#"{"conversation_key":"c","interaction_id":1}"#
            )
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    // 管理者でも、CSRF の印が欠けた・合わない POST は 403 で、位置は進まない。
    // 先に未読の基準を確定してから turn を足し、未読として数えられる状態にしておく。
    let (open, state) = app_with(AdminAuthConfig::new("admin", None));
    assert_eq!(counts(&attention(&open).await), [0, 0, 0, 0]);
    let id = state
        .sessions
        .record_received(InteractionRecord {
            conversation_key: Some("c".into()),
            model: "m".into(),
            api_key_name: Some("admin".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    state
        .sessions
        .record_completed(id, "ok", None, None)
        .await
        .unwrap();
    assert_eq!(counts(&attention(&open).await), [0, 0, 1, 1]);
    let body = json!({"conversation_key": "c", "interaction_id": id}).to_string();
    let forged = |headers: &[(&'static str, &'static str)]| {
        let mut request = bare("POST", "/admin/chat/seen", &body);
        for (name, value) in headers {
            request.headers_mut().insert(*name, value.parse().unwrap());
        }
        request
    };
    for headers in [
        // 印 (`x-kotoyose-admin`) が無い。
        vec![("origin", "http://localhost")],
        // 印はあるが、origin が別。
        vec![("origin", "http://evil.example"), ("x-kotoyose-admin", "1")],
        // 印はあるが、origin も referer も無い。
        vec![("x-kotoyose-admin", "1")],
    ] {
        assert_eq!(
            send(&open, forged(&headers)).await.status(),
            StatusCode::FORBIDDEN,
            "{headers:?}"
        );
        assert_eq!(counts(&attention(&open).await), [0, 0, 1, 1], "{headers:?}");
    }
    assert_eq!(seen(&open, "c", id).await.status(), StatusCode::OK);
    assert_eq!(counts(&attention(&open).await), [0, 0, 0, 0]);
}

/// 利用者が止めた turn は、実際の停止の経路で `failed` + `CANCELLED_REASON` として残り、未読に数えない。
#[tokio::test]
async fn a_turn_the_user_stops_is_not_unread() {
    let (app, state) = app();
    attention(&app).await;
    let started = send(&app, detached("ask", "stopped")).await;
    assert_eq!(started.status(), StatusCode::OK);
    let turn_id = started.headers()["x-kotoyose-turn-id"]
        .to_str()
        .unwrap()
        .to_owned();
    // 承認待ちになってから止める。
    attention_where(&app, |body| counts(body)[0] == 1).await;
    let stopped = send(
        &app,
        request(
            "POST",
            &format!("/admin/chat/turns/{turn_id}/cancel"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(stopped.status(), StatusCode::ACCEPTED);
    // 止めた turn は failed で残る (保存の仕方を固定する)。数えるのは待ちが消えてから。
    let mut recorded = None;
    for _ in 0..200 {
        let rows = state
            .sessions
            .list_paginated(
                &kotoyose_storage::InteractionListFilter {
                    owners: vec!["admin".into()],
                    ..Default::default()
                },
                10,
                0,
            )
            .await
            .unwrap()
            .0;
        if let Some(row) = rows.iter().find(|row| row.status == "failed") {
            recorded = Some(row.clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let recorded = recorded.expect("the stopped turn is recorded as failed");
    assert_eq!(
        recorded.error_message.as_deref(),
        Some(kotoyose_storage::CANCELLED_REASON)
    );
    assert_eq!(counts(&attention(&app).await), [0, 0, 0, 0]);

    // 同じ経路の通常の失敗は、未読に数える。
    send(&app, detached("fail", "broken")).await;
    let body = attention_where(&app, |body| counts(body)[2] == 1).await;
    assert_eq!(item(&body, "unread")["conversation_key"], "broken");
    assert_eq!(item(&body, "unread")["status"], "failed");
}

/// 開いたままの画面が、Host の更新と再起動に気づける。
#[tokio::test]
async fn the_answer_names_the_console_and_the_running_host() {
    let state = AppState::with_drivers(
        kotoyose_domain::ConfigV2::default(),
        None,
        kotoyose_storage::StoragePool::memory(),
        kotoyose_server::AdminAuthConfig::new("admin", None),
        None,
        Default::default(),
    );
    let body = attention(&build_router(state)).await;
    assert_eq!(body["console"].as_str().unwrap().len(), 12);
    assert_eq!(body["instance"], kotoyose_server::instance_id());
}
