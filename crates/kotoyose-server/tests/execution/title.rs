//! 会話タイトルの自動生成を、Console の detached turn の経路 (HTTP) で確かめる。
//! 会話を動かす接続とタイトル用の接続のそれぞれに偽の driver を差す。
use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use kotoyose_domain::{
    Alias, AuthConfig, ComboCandidate, Compose, ConfigV2, Connection, DataPolicy, Driver, Machine,
    ModelOverride, Place, Placement, Pool, TurnEvent,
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
use tokio::sync::Notify;
use tower::ServiceExt;

/// 会話を動かす偽の driver。`limited` のモデルは 429 で落ちる。
/// 最後の依頼が `STOP-ME` で始まる turn は、本文を少し出してから `hanging` に知らせ、停止されるまで終わらない。
struct Chat {
    hanging: Arc<Notify>,
}

#[async_trait]
impl AgentDriver for Chat {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let hang = matches!(
            req.messages.last().map(|message| &message.content),
            Some(kotoyose_protocol::MessageContent::Text(text)) if text.starts_with("STOP-ME")
        );
        let hanging = self.hanging.clone();
        Ok(Box::pin(async_stream::stream! {
            if req.model == "limited" {
                yield TurnEvent::Error { code: "rate_limited".into(), message: "busy".into(), retryable: true };
                return;
            }
            yield TurnEvent::TextDelta { text: "Use a tower layer.".into(), block: None };
            if hang {
                hanging.notify_one();
                std::future::pending::<()>().await;
            }
            yield TurnEvent::Done { runtime_session_id: None, finish_reason: "stop".into() };
        }))
    }
}

/// タイトル用の偽の driver。受けた入力を覚え、`gate` があれば返す前に待つ。
#[derive(Default)]
struct Titler {
    inputs: Mutex<Vec<String>>,
    gate: Mutex<Option<Arc<Notify>>>,
}

impl Titler {
    fn calls(&self) -> usize {
        self.inputs.lock().unwrap().len()
    }

    fn gated(&self) -> Arc<Notify> {
        let gate = Arc::new(Notify::new());
        *self.gate.lock().unwrap() = Some(gate.clone());
        gate
    }
}

#[async_trait]
impl AgentDriver for Titler {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        if let kotoyose_protocol::MessageContent::Text(text) = &req.messages[0].content {
            self.inputs.lock().unwrap().push(text.clone());
        }
        let gate = self.gate.lock().unwrap().clone();
        Ok(Box::pin(async_stream::stream! {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            yield TurnEvent::TextDelta { text: "<title>Tower layers</title>".into(), block: None };
            yield TurnEvent::Done { runtime_session_id: None, finish_reason: "stop".into() };
        }))
    }
}

fn connection(policy: DataPolicy) -> Connection {
    Connection {
        driver: Driver::Openai,
        auth: AuthConfig::LocalLlm {
            base_url: "http://localhost:9".into(),
        },
        on: Placement::Local,
        provider: None,
        data_policy: policy,
        show_quota: false,
        artifacts: false,
        env: Default::default(),
    }
}

/// `source` が会話を動かす接続の policy、`titler` がタイトル用の接続の policy。
fn config(source: DataPolicy, titler: DataPolicy) -> ConfigV2 {
    let mut config = ConfigV2::default();
    config
        .connections
        .insert("local".into(), connection(source));
    config
        .connections
        .insert("titler".into(), connection(titler));
    config.aliases.insert(
        "chat".into(),
        Alias {
            connection: "local".into(),
            model: "ok".into(),
            ..Default::default()
        },
    );
    config.settings.insert(
        "title_generation".into(),
        serde_yaml_ng::from_str("candidates: [{connection: titler, model: m}]").unwrap(),
    );
    config
}

struct App {
    state: Arc<AppState>,
    router: Router,
    titler: Arc<Titler>,
    hanging: Arc<Notify>,
}

fn app(config: ConfigV2) -> App {
    let titler = Arc::new(Titler::default());
    let hanging = Arc::new(Notify::new());
    let chat = Arc::new(Chat {
        hanging: hanging.clone(),
    });
    let drivers: HashMap<String, Arc<dyn AgentDriver>> = HashMap::from([
        ("local".into(), chat.clone() as Arc<dyn AgentDriver>),
        ("open".into(), chat as Arc<dyn AgentDriver>),
        ("titler".into(), titler.clone() as Arc<dyn AgentDriver>),
    ]);
    let state = AppState::with_drivers(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
        drivers,
    );
    App {
        router: build_router(state.clone()),
        state,
        titler,
        hanging,
    }
}

fn request(method: &str, path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(format!("http://localhost{path}"))
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

impl App {
    async fn send(&self, request: Request<Body>) -> axum::response::Response {
        self.router.clone().oneshot(request).await.unwrap()
    }

    async fn json(&self, request: Request<Body>) -> Value {
        let response = self.send(request).await;
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }

    /// Console の detached turn を送り、終端イベントまで受けて返る。
    async fn chat(&self, model: &str, key: &str, prompt: &str) {
        self.chat_selected(model, key, prompt, None).await;
    }

    /// `selection` は Console の組み合わせ (一時 alias に展開される)。
    async fn chat_selected(&self, model: &str, key: &str, prompt: &str, selection: Option<Value>) {
        let mut body = json!({"model": model, "stream": true, "messages": [{"role": "user", "content": prompt}]});
        if let Some(selection) = selection {
            body["selection"] = selection;
        }
        let mut chat = request("POST", "/admin/chat/completions", body);
        for (name, value) in [
            ("x-conversation-key", key),
            ("x-kotoyose-detach", "1"),
            ("x-kotoyose-events", "1"),
        ] {
            chat.headers_mut().insert(name, value.parse().unwrap());
        }
        let response = self.send(chat).await;
        assert_eq!(response.status(), StatusCode::OK);
        let id = response.headers()["x-kotoyose-turn-id"]
            .to_str()
            .unwrap()
            .to_owned();
        let replay = self
            .send(request(
                "GET",
                &format!("/admin/chat/turns/{id}/events?after_seq=-1"),
                json!({}),
            ))
            .await;
        let body = tokio::time::timeout(Duration::from_secs(10), replay.into_body().collect())
            .await
            .expect("the turn ends")
            .unwrap()
            .to_bytes();
        assert!(String::from_utf8_lossy(&body).ends_with("data: [DONE]\n\n"));
    }

    /// Console の turn を送り、driver が本文を出した後で停止して、終端まで受ける。
    async fn chat_and_stop(&self, model: &str, key: &str, prompt: &str) {
        let body = json!({"model": model, "stream": true, "messages": [{"role": "user", "content": prompt}]});
        let mut chat = request("POST", "/admin/chat/completions", body);
        for (name, value) in [
            ("x-conversation-key", key),
            ("x-kotoyose-detach", "1"),
            ("x-kotoyose-events", "1"),
        ] {
            chat.headers_mut().insert(name, value.parse().unwrap());
        }
        let response = self.send(chat).await;
        assert_eq!(response.status(), StatusCode::OK);
        let id = response.headers()["x-kotoyose-turn-id"]
            .to_str()
            .unwrap()
            .to_owned();
        tokio::time::timeout(Duration::from_secs(10), self.hanging.notified())
            .await
            .expect("the reply starts");
        self.send(request(
            "POST",
            &format!("/admin/chat/turns/{id}/cancel"),
            json!({}),
        ))
        .await;
        tokio::time::timeout(Duration::from_secs(10), response.into_body().collect())
            .await
            .expect("the turn stops")
            .unwrap();
    }

    /// 会話の最初の行 (管理画面の JSON ではなく、保存した行そのもの)。
    async fn first_row(&self, key: &str) -> kotoyose_storage::InteractionRecord {
        self.state
            .sessions
            .session_history(key, None, None, &[Some("admin")])
            .await
            .unwrap()
            .into_iter()
            .min_by_key(|row| (row.received_at, row.id))
            .expect("a saved turn")
    }

    async fn detail(&self, key: &str) -> Value {
        self.json(request("GET", &format!("/admin/sessions/{key}"), json!({})))
            .await
    }

    /// `auto_title_state` が `state` になるまで待つ。
    async fn wait_state(&self, key: &str, state: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let detail = self.detail(key).await;
                if detail["auto_title_state"] == state {
                    return detail;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("auto_title_state never became {state}"))
    }
}

#[tokio::test]
async fn the_first_console_turn_is_pending_at_the_end_event_and_done_later() {
    let app = app(config(DataPolicy::NoTraining, DataPolicy::NoTraining));
    let gate = app.titler.gated();
    app.chat("chat", "c1", "How do I write axum middleware?")
        .await;
    // 終端イベントを受けた時点で、すでに claim 済み (モデルの完了は待っていない)。
    let pending = app.detail("c1").await;
    assert_eq!(pending["auto_title_state"], "pending");
    assert!(pending["auto_title"].is_null());
    gate.notify_one();
    let done = app.wait_state("c1", "done").await;
    assert_eq!(done["auto_title"], "Tower layers");
    assert_eq!(done["title"], "Tower layers");
    assert!(done["custom_title"].is_null());
    let sent = app.titler.inputs.lock().unwrap()[0].clone();
    assert!(sent.contains("How do I write axum middleware?"));
    assert!(sent.contains("Use a tower layer."));
}

#[tokio::test]
async fn a_second_turn_does_not_call_the_model() {
    let app = app(config(DataPolicy::NoTraining, DataPolicy::NoTraining));
    app.chat("chat", "c1", "first").await;
    app.wait_state("c1", "done").await;
    app.chat("chat", "c1", "second").await;
    app.chat("chat", "c1", "third").await;
    assert_eq!(app.titler.calls(), 1);
}

#[tokio::test]
async fn a_manual_title_wins_and_the_auto_title_stays_visible_after_it_is_removed() {
    let app = app(config(DataPolicy::NoTraining, DataPolicy::NoTraining));
    let gate = app.titler.gated();
    app.chat("chat", "c1", "first").await;
    // 生成中に手動で改名する。
    app.json(request(
        "PUT",
        "/admin/sessions/title",
        json!({"conversation_key": "c1", "title": "Mine"}),
    ))
    .await;
    gate.notify_one();
    let done = app.wait_state("c1", "done").await;
    assert_eq!(done["title"], "Mine");
    assert_eq!(done["custom_title"], "Mine");
    assert_eq!(done["auto_title"], "Tower layers");
    app.json(request(
        "PUT",
        "/admin/sessions/title",
        json!({"conversation_key": "c1", "title": null}),
    ))
    .await;
    let after = app.detail("c1").await;
    assert_eq!(after["title"], "Tower layers");
    assert!(after["custom_title"].is_null());
}

#[tokio::test]
async fn a_source_that_may_not_train_sends_nothing_to_a_connection_that_may() {
    let app = app(config(DataPolicy::NoTraining, DataPolicy::TrainingAllowed));
    app.chat("chat", "c1", "first").await;
    app.chat("chat", "c1", "second").await;
    assert_eq!(app.titler.calls(), 0);
    let detail = app.detail("c1").await;
    assert_eq!(detail["auto_title_state"], "none");
    assert!(detail["auto_title"].is_null());
}

#[tokio::test]
async fn a_source_that_may_train_can_use_a_connection_that_may() {
    let app = app(config(
        DataPolicy::TrainingAllowed,
        DataPolicy::TrainingAllowed,
    ));
    app.chat("chat", "c1", "first").await;
    app.wait_state("c1", "done").await;
    assert_eq!(app.titler.calls(), 1);
}

/// `pool` は、最初の候補 (`local`、NoTraining) が 429 で落ち、2 番目 (`open`) で動く combo。
fn combo_config(open: DataPolicy, titler: DataPolicy) -> ConfigV2 {
    let mut config = config(DataPolicy::NoTraining, titler);
    config.connections.insert("open".into(), connection(open));
    config.places.insert(
        "host".into(),
        Place {
            on: Machine::Host,
            isolation: Default::default(),
            cwd: None,
            roots: Vec::new(),
            description: None,
        },
    );
    for (model, connection) in [("openai/limited", "local"), ("openai/ok", "open")] {
        config.models.insert(
            model.into(),
            ModelOverride {
                connections: vec![connection.into()],
                ..ModelOverride::default()
            },
        );
    }
    config.pools.insert(
        "pool-combo".into(),
        Pool {
            candidates: ["limited", "ok"]
                .iter()
                .map(|model| ComboCandidate {
                    model: format!("openai/{model}"),
                    effort: None,
                    connection: None,
                    key: None,
                })
                .collect(),
            ..Default::default()
        },
    );
    config.aliases.insert(
        "pool".into(),
        Alias {
            compose: Some(Compose {
                model: "pool-combo".into(),
                effort: None,
                toolset: None,
                place: "host".into(),
                approval: None,
            }),
            ..Default::default()
        },
    );
    config
}

#[tokio::test]
async fn the_policy_comes_from_the_candidate_that_actually_ran() {
    // 最初の候補 (NoTraining) は落ち、TrainingAllowed の 2 番目で動いた。
    // 動いた接続が基準なので、TrainingAllowed のタイトル用接続が使える。
    let app = app(combo_config(
        DataPolicy::TrainingAllowed,
        DataPolicy::TrainingAllowed,
    ));
    app.chat("pool", "c1", "first").await;
    app.wait_state("c1", "done").await;
    assert_eq!(app.titler.calls(), 1);
}

#[tokio::test]
async fn a_combo_that_ran_on_a_strict_candidate_keeps_the_strict_policy() {
    // 動いた 2 番目の候補が NoTraining なら、TrainingAllowed のタイトル用接続へは送らない。
    let app = app(combo_config(
        DataPolicy::NoTraining,
        DataPolicy::TrainingAllowed,
    ));
    app.chat("pool", "c1", "first").await;
    app.chat("pool", "c1", "second").await;
    assert_eq!(app.titler.calls(), 0);
}

#[tokio::test]
async fn an_ad_hoc_alias_resolves_the_connection_that_ran() {
    // Console の組み合わせ (`adhoc:…`) は保存設定に無い一時 alias で動く。
    let mut config = combo_config(DataPolicy::TrainingAllowed, DataPolicy::TrainingAllowed);
    config.models.entry("openai/ok".into()).or_default();
    let app = app(config);
    app.chat_selected(
        "chat",
        "c1",
        "first",
        Some(json!({"model": "openai/ok", "place": "host", "connection": "open"})),
    )
    .await;
    app.wait_state("c1", "done").await;
    assert_eq!(app.titler.calls(), 1);
    // 一時 alias は保存設定に無い。
    assert!(
        !app.state
            .config
            .read()
            .await
            .aliases
            .keys()
            .any(|name| name.starts_with("adhoc:"))
    );
}

#[tokio::test]
async fn deleting_the_conversation_while_the_title_is_generated_leaves_nothing() {
    let app = app(config(DataPolicy::NoTraining, DataPolicy::NoTraining));
    let gate = app.titler.gated();
    app.chat("chat", "c1", "first").await;
    assert_eq!(app.detail("c1").await["auto_title_state"], "pending");
    let deleted = app
        .send(request("DELETE", "/admin/sessions/c1", json!({})))
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    gate.notify_one();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        app.state
            .sessions
            .get_auto_title("c1")
            .await
            .unwrap()
            .is_none(),
        "the row must not come back"
    );
    let detail = app.detail("c1").await;
    assert_eq!(detail["auto_title_state"], "none");
    assert!(detail["auto_title"].is_null());
    assert_eq!(detail["turns"], json!([]));
}

#[tokio::test]
async fn admin_list_and_detail_show_the_auto_title_and_the_empty_branch_has_the_fields() {
    let app = app(config(DataPolicy::NoTraining, DataPolicy::NoTraining));
    app.chat("chat", "c1", "first").await;
    app.wait_state("c1", "done").await;
    let list = app.json(request("GET", "/admin/sessions", json!({}))).await;
    let item = &list["items"][0];
    assert_eq!(item["auto_title"], "Tower layers");
    assert_eq!(item["title"], "Tower layers");
    assert!(item["custom_title"].is_null());
    assert!(
        item.get("auto_title_state").is_none(),
        "the list has no state"
    );
    // 空の会話の分岐。
    let empty = app.detail("no-such-conversation").await;
    assert!(empty["auto_title"].is_null());
    assert_eq!(empty["auto_title_state"], "none");
    assert!(empty["title"].is_null());
}

#[tokio::test]
async fn the_client_json_does_not_gain_an_auto_title() {
    let app = app(config(DataPolicy::NoTraining, DataPolicy::NoTraining));
    let client = app
        .json(request(
            "PUT",
            "/admin/clients/narrow",
            json!({
                "aliases": ["chat"], "places": ["local"], "max_surface": "read",
                "allow_full": false, "scopes": ["sessions:export"], "workspace_roots": ["/tmp"],
            }),
        ))
        .await;
    let _ = client;
    let key = app
        .json(request(
            "POST",
            "/admin/api-keys",
            json!({"name": "narrow-key", "client": "narrow"}),
        ))
        .await;
    let token = key["key"].as_str().unwrap().to_owned();
    // client の会話に自動タイトルを付けて、client の JSON に出ないことを確かめる。
    let id = app
        .state
        .sessions
        .record_received(kotoyose_storage::InteractionRecord {
            conversation_key: Some("client-conv".into()),
            api_key_name: Some("narrow-key".into()),
            prompt: "hello".into(),
            metadata: json!({"ran_on_policy": "no_training"}),
            ..Default::default()
        })
        .await
        .unwrap();
    app.state
        .sessions
        .record_completed(id, "hi", None, None)
        .await
        .unwrap();
    assert!(
        app.state
            .sessions
            .insert_auto_title_done("client-conv", "Generated", None, None)
            .await
            .unwrap()
    );
    let get = |path: &str| {
        Request::builder()
            .uri(format!("http://localhost{path}"))
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap()
    };
    let list = app.json(get("/v1/sessions")).await;
    let detail = app.json(get("/v1/sessions/client-conv")).await;
    for json in [&list["items"][0], &detail] {
        assert!(json.get("auto_title").is_none(), "{json}");
        assert!(json.get("auto_title_state").is_none(), "{json}");
        assert_eq!(json["title"], "Generated");
        assert!(json["custom_title"].is_null());
        assert!(!json.to_string().contains("ran_on_policy"), "{json}");
    }
    let export = app.json(get("/v1/sessions/export")).await;
    assert_eq!(export["items"].as_array().unwrap().len(), 1);
    assert!(!export.to_string().contains("ran_on_policy"), "{export}");
}

#[tokio::test]
async fn a_stopped_first_console_request_is_what_the_title_is_made_from() {
    let app = app(config(DataPolicy::NoTraining, DataPolicy::NoTraining));
    app.chat_and_stop("chat", "c1", "STOP-ME investigate the crash")
        .await;
    let row = app.first_row("c1").await;
    assert_eq!(row.status, "failed");
    assert_eq!(row.metadata["ran_on_policy"], "no_training");
    // 引き継ぎは `run_connection` だけを見る。detached の行には今まで通り書かない。
    assert!(row.metadata.get("run_connection").is_none());
    app.chat("chat", "c1", "why did it stop?").await;
    app.wait_state("c1", "done").await;
    let sent = app.titler.inputs.lock().unwrap()[0].clone();
    assert!(sent.contains("investigate the crash"), "{sent}");
    assert!(!sent.contains("why did it stop?"), "{sent}");
}

#[tokio::test]
async fn a_combo_turn_keeps_the_strictest_policy_the_request_was_sent_to() {
    // 最初の候補 (NoTraining) にも依頼は渡っている。動いたのが緩い 2 番目でも、厳しい方を残す。
    let app = app(combo_config(
        DataPolicy::TrainingAllowed,
        DataPolicy::TrainingAllowed,
    ));
    app.chat_and_stop("pool", "c1", "STOP-ME first").await;
    assert_eq!(
        app.first_row("c1").await.metadata["ran_on_policy"],
        "no_training"
    );
    app.chat("pool", "c1", "second").await;
    assert_eq!(app.titler.calls(), 0);
}

#[tokio::test]
async fn the_recorded_policy_is_in_no_response() {
    let app = app(config(DataPolicy::NoTraining, DataPolicy::NoTraining));
    app.chat("chat", "c1", "first").await;
    let row = app.first_row("c1").await;
    assert_eq!(row.metadata["ran_on_policy"], "no_training");
    for path in [
        "/admin/sessions/c1".to_owned(),
        "/admin/interactions".to_owned(),
        format!("/admin/interactions/{}", row.id),
    ] {
        let response = app.send(request("GET", &path, json!({}))).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("rewind_target"), "{path}: {body}");
        assert!(!body.contains("ran_on_policy"), "{path}: {body}");
    }
}
