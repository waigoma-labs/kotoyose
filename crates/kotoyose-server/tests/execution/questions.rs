//! 質問への回答 API と、`auto` 承認プリセットの driver 対応の検査。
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
use kotoyose_storage::StoragePool;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tower::ServiceExt;

/// 質問を出し、返ってきた回答を記録する driver。
#[derive(Default)]
struct Questioner {
    answers: Arc<Mutex<Vec<Option<kotoyose_domain::QuestionAnswers>>>>,
    notify: Arc<tokio::sync::Notify>,
}

impl Questioner {
    /// ドライバーが回答を受け取るまで待つ。
    async fn received(&self) -> Vec<Option<kotoyose_domain::QuestionAnswers>> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = self.notify.notified();
                if !self.answers.lock().unwrap().is_empty() {
                    return self.answers.lock().unwrap().clone();
                }
                notified.await;
            }
        })
        .await
        .expect("driver received the answer")
    }
}

fn option(label: &str) -> QuestionOption {
    QuestionOption {
        label: label.into(),
        description: String::new(),
    }
}

#[async_trait]
impl AgentDriver for Questioner {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let sink = self.answers.clone();
        let notify = self.notify.clone();
        let approvals = req.approvals.clone();
        Ok(Box::pin(async_stream::stream! {
            if let Some(approvals) = approvals {
                let questions = vec![
                    ApprovalQuestion {
                        id: "pick".into(),
                        question: "Which?".into(),
                        options: vec![option("A"), option("B")],
                        ..Default::default()
                    },
                    ApprovalQuestion {
                        id: "many".into(),
                        question: "Several?".into(),
                        options: vec![option("X"), option("Y")],
                        multi_select: true,
                        allow_other: true,
                        ..Default::default()
                    },
                ];
                let (event, pending) = approvals.request_questions("q", "Question", questions).unwrap();
                yield event;
                let answer = pending.wait_answer().await.unwrap();
                sink.lock().unwrap().push(answer.answers);
                notify.notify_waiters();
            }
            yield TurnEvent::Done { runtime_session_id: None, finish_reason: "stop".into() };
        }))
    }
}

fn connection(driver: Driver, auth: AuthConfig) -> Connection {
    Connection {
        driver,
        auth,
        on: kotoyose_domain::Placement::Local,
        provider: None,
        data_policy: DataPolicy::NoTraining,
        show_quota: false,
        artifacts: false,
        env: Default::default(),
    }
}

fn alias(connection: &str, preset: PresetId) -> Alias {
    Alias {
        connection: connection.into(),
        model: "m".into(),
        approval_preset: Some(preset),
        ..Alias::default()
    }
}

fn config() -> ConfigV2 {
    let mut config = ConfigV2::default();
    config.connections.insert(
        "claude".into(),
        connection(
            Driver::Claude,
            AuthConfig::Subscription {
                config_dir: None,
                home: None,
            },
        ),
    );
    config.connections.insert(
        "local".into(),
        connection(
            Driver::Openai,
            AuthConfig::LocalLlm {
                base_url: "http://localhost:9".into(),
            },
        ),
    );
    config
        .aliases
        .insert("q".into(), alias("claude", PresetId::AskAll));
    config
        .aliases
        .insert("auto-claude".into(), alias("claude", PresetId::Auto));
    config
        .aliases
        .insert("auto-local".into(), alias("local", PresetId::Auto));
    config.validate().expect("fixture config");
    config
}

fn app() -> (Arc<Questioner>, Router, Arc<AppState>) {
    let driver = Arc::new(Questioner::default());
    let drivers: HashMap<String, Arc<dyn AgentDriver>> = HashMap::from(
        ["claude", "local"].map(|name| (name.into(), driver.clone() as Arc<dyn AgentDriver>)),
    );
    let state = AppState::with_drivers(
        config(),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
        drivers,
    );
    let router = build_router(state.clone());
    (driver, router, state)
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

/// 承認待ちの行 (質問を含む) が一覧に現れるまで待つ。
async fn pending_row(app: &Router) -> Value {
    for _ in 0..200 {
        let listing =
            json_body(send(app, request("GET", "/admin/chat/turns", json!({}))).await).await;
        if let Some(row) = listing["turns"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|turn| turn["pending_approvals"].get(0).cloned())
        {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("no pending approval");
}

async fn decide(app: &Router, id: &str, body: Value) -> StatusCode {
    send(
        app,
        request("POST", &format!("/admin/chat/approvals/{id}"), body),
    )
    .await
    .status()
}

#[tokio::test]
async fn a_question_is_listed_and_validated_before_it_is_answered() {
    let (driver, app, _state) = app();
    assert_eq!(
        send(&app, detached("q", "conv")).await.status(),
        StatusCode::OK
    );
    let row = pending_row(&app).await;
    let id = row["request_id"].as_str().unwrap().to_owned();
    // 再読み込みした console が描画できるよう、一覧に質問が載る。
    assert_eq!(row["questions"][0]["id"], "pick");
    assert_eq!(row["questions"][1]["multi_select"], true);

    let invalid = [
        // 回答の欠落
        json!({"decision": "answer", "answers": {"pick": ["A"]}}),
        json!({"decision": "answer"}),
        // 提示されていない選択肢 (自由記述を許さない質問)
        json!({"decision": "answer", "answers": {"pick": ["Z"], "many": ["X"]}}),
        // 単一選択に複数
        json!({"decision": "answer", "answers": {"pick": ["A", "B"], "many": ["X"]}}),
        // 長すぎる自由記述
        json!({"decision": "answer", "answers": {"pick": ["A"], "many": ["x".repeat(2001)]}}),
        // 質問にはセッション許可も通常の許可も使えない
        json!({"decision": "allow_for_session"}),
        json!({"decision": "allow_once"}),
    ];
    for body in invalid {
        assert_eq!(
            decide(&app, &id, body.clone()).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body}"
        );
    }
    // 複数選択に選択肢と自由記述を混ぜられる。
    let ok =
        json!({"decision": "answer", "answers": {"pick": ["B"], "many": ["X", "something else"]}});
    assert_eq!(decide(&app, &id, ok).await, StatusCode::OK);
    let seen = driver.received().await;
    let answers = seen[0].clone().expect("answers reach the driver");
    assert_eq!(answers["pick"], ["B"]);
    assert_eq!(answers["many"], ["X", "something else"]);
}

#[tokio::test]
async fn declining_a_question_resolves_it_without_answers() {
    let (driver, app, _state) = app();
    assert_eq!(
        send(&app, detached("q", "decline")).await.status(),
        StatusCode::OK
    );
    let id = pending_row(&app).await["request_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        decide(&app, &id, json!({"decision": "reject_once"})).await,
        StatusCode::OK
    );
    assert_eq!(driver.received().await, vec![None]);
}

#[tokio::test]
async fn answer_is_refused_for_an_ordinary_approval() {
    let (_driver, app, state) = app();
    // 質問ではない要求 (質問の登録がない id) に answer は使えない。
    let (_event, _pending) = {
        let approvals = kotoyose_runtime::TurnApprovals::new(state.approvals.clone(), "admin");
        approvals.request("tool", "Run", "execute").unwrap()
    };
    let id = _pending.id.clone();
    assert_eq!(
        decide(
            &app,
            &id,
            json!({"decision": "answer", "answers": {"a": ["b"]}})
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn auto_preset_is_rejected_for_a_driver_without_an_auto_mode() {
    let (_driver, app, state) = app();
    let refused = send(&app, detached("auto-local", "auto-local")).await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        json_body(refused).await["detail"]
            .as_str()
            .unwrap()
            .contains("auto approval preset")
    );
    // Claude は対応する。
    let accepted = send(&app, detached("auto-claude", "auto-claude")).await;
    assert_eq!(accepted.status(), StatusCode::OK);

    // 同じ判定が Console のカタログにも出る。
    let catalog =
        json_body(send(&app, request("GET", "/admin/components/catalog", json!({}))).await).await;
    assert_eq!(catalog["auto_mode"]["claude"], "native");
    assert_eq!(catalog["auto_mode"]["local"], "unsupported");
    let alias = |name: &str| {
        catalog["aliases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == name)
            .cloned()
            .unwrap()
    };
    assert_eq!(alias("auto-claude")["auto_mode"], "native");
    assert_eq!(alias("auto-local")["auto_mode"], "unsupported");
    assert!(
        catalog["presets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "auto")
    );
    let _ = state;
}
