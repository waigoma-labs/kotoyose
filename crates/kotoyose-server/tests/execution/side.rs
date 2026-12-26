//! サイドチャット (`/admin/chat/side/{key}`): 元の会話の文脈を引き継いだ別の会話で、道具なしで答える。
//! driver は受け取った `TurnRequest` を記録し、本文の合図で振る舞いを変える。
use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use kotoyose_domain::{
    Alias, AuthConfig, ConfigV2, Connection, DataPolicy, Driver, Machine, ModelOverride, Place,
    Placement, SkillDef, SkillsMode, Toolset, TurnEvent,
    approval::{Rule, TurnApproval},
};
use kotoyose_runtime::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::{InteractionRecord, SessionRepository, StoragePool};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;
use tower::ServiceExt;

mod model;

const MARKERS: i64 = 20;

/// 依頼を記録する driver。最後の user の本文に `hold` があれば、道具を使った途中の状態で `release` まで待つ。
struct Recorder {
    requests: Mutex<Vec<TurnRequest>>,
    release: watch::Sender<bool>,
    /// 分岐点 (`turn_reference`) を返すか。返さない driver の会話はテキストの引き継ぎになる。
    forkable: bool,
}

impl Recorder {
    fn new(forkable: bool) -> Arc<Self> {
        Arc::new(Self {
            requests: Mutex::default(),
            release: watch::channel(false).0,
            forkable,
        })
    }

    fn requests(&self) -> Vec<TurnRequest> {
        self.requests.lock().unwrap().clone()
    }

    fn last(&self) -> TurnRequest {
        self.requests().pop().expect("a request")
    }

    fn release(&self) {
        self.release.send_replace(true);
    }
}

fn last_text(req: &TurnRequest) -> String {
    match &req.messages.last().expect("a message").content {
        kotoyose_protocol::MessageContent::Text(text) => text.clone(),
        other => format!("{other:?}"),
    }
}

/// 質問の前に添えた参考情報を除いた本文。
fn question_text(req: &TurnRequest) -> String {
    let text = last_text(req);
    match text.split_once("</main-conversation-update>\n\n") {
        Some((_, question)) => question.to_owned(),
        None => text,
    }
}

#[async_trait]
impl AgentDriver for Recorder {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let number = {
            let mut requests = self.requests.lock().unwrap();
            requests.push(req.clone());
            requests.len()
        };
        let text = question_text(&req);
        let session = req
            .resume_session_id
            .clone()
            .unwrap_or_else(|| format!("session-{number}"));
        if self.forkable {
            let _ = req.turn_reference.set(format!("ref-{number}"));
        }
        let mut released = self.release.subscribe();
        Ok(Box::pin(async_stream::stream! {
            if text.contains("hold") {
                yield TurnEvent::TextDelta { text: "Looking at the logs. ".into(), block: None };
                yield TurnEvent::ToolCall {
                    id: "t1".into(),
                    name: "Bash".into(),
                    kind: "execute".into(),
                    title: "cat HIDDEN-TOOL-INPUT".into(),
                    status: "in_progress".into(),
                    input: Some(json!({"command": "cat HIDDEN-TOOL-INPUT"})),
                };
                yield TurnEvent::ToolResult {
                    id: "t1".into(),
                    is_error: false,
                    summary: "HIDDEN-TOOL-OUTPUT".into(),
                    output: None,
                };
                if text.contains("long") {
                    yield TurnEvent::TextDelta { text: "あ".repeat(12_000), block: None };
                }
                yield TurnEvent::TextDelta { text: "Found the cause.".into(), block: None };
                // 参考情報に入らない出来事を重ねて、ここまでが公開されたことを試験が件数で待てるようにする。
                for _ in 0..MARKERS {
                    yield TurnEvent::Warning { message: "waiting".into() };
                }
                while !*released.borrow_and_update() {
                    if released.changed().await.is_err() {
                        break;
                    }
                }
            } else {
                yield TurnEvent::TextDelta { text: format!("answer to {text}"), block: None };
            }
            yield TurnEvent::Done { runtime_session_id: Some(session), finish_reason: "stop".into() };
        }))
    }
}

fn connection(driver: Driver, data_policy: DataPolicy) -> Connection {
    Connection {
        driver,
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
        on: Placement::Local,
        provider: None,
        data_policy,
        show_quota: false,
        artifacts: false,
        env: Default::default(),
    }
}

fn config() -> ConfigV2 {
    let mut config = ConfigV2::default();
    for (name, driver, policy) in [
        ("claude", Driver::Claude, DataPolicy::NoTraining),
        ("codex", Driver::Codex, DataPolicy::NoTraining),
        ("learning", Driver::Claude, DataPolicy::TrainingAllowed),
    ] {
        config
            .connections
            .insert(name.into(), connection(driver, policy));
    }
    for (name, connection, model) in [
        ("main", "claude", "model-main"),
        ("other", "claude", "model-other"),
        ("codex", "codex", "model-codex"),
        ("learning", "learning", "model-learning"),
    ] {
        config.aliases.insert(
            name.into(),
            Alias {
                connection: connection.into(),
                model: model.into(),
                reasoning_effort: Some("high".into()),
                ..Alias::default()
            },
        );
    }
    // 道具を持つ元の alias。サイドチャットには MCP も委譲も渡らない。
    config.mcps.insert(
        "tracker".into(),
        serde_json::from_value(json!({"type": "stdio", "command": "/bin/true"})).expect("mcp"),
    );
    let main = config.aliases.get_mut("main").unwrap();
    main.mcps = vec!["tracker".into()];
    main.delegates = vec!["other".into()];
    config.validate().expect("fixture config");
    config
}

struct World {
    app: Router,
    state: Arc<AppState>,
    driver: Arc<Recorder>,
}

fn world_with(config: ConfigV2, auth: AdminAuthConfig, pool: StoragePool, forkable: bool) -> World {
    let driver = Recorder::new(forkable);
    let shared: Arc<dyn AgentDriver> = driver.clone();
    let drivers: HashMap<String, Arc<dyn AgentDriver>> = ["claude", "codex", "learning", "local"]
        .map(|name| (name.to_owned(), shared.clone()))
        .into();
    let state = AppState::with_drivers(config, None, pool, auth, None, drivers);
    // 委譲の MCP を渡せる状態にして、サイドチャットには渡らないことを確かめられるようにする。
    state.set_self_url("127.0.0.1:1".parse().unwrap());
    World {
        app: build_router(state.clone()),
        state,
        driver,
    }
}

fn world() -> World {
    world_with(
        config(),
        AdminAuthConfig::new("admin", None),
        StoragePool::memory(),
        true,
    )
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

async fn json_body(response: axum::response::Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
}

async fn text_body(response: axum::response::Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// SSE の本文の断片をつなげる (伏せ字の都合で分かれて届く)。
fn content(stream: &str) -> String {
    stream
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .filter_map(|event| {
            event["choices"][0]["delta"]["content"]
                .as_str()
                .map(str::to_owned)
        })
        .collect()
}

/// 条件が成り立つまで待つ。
async fn wait_for(what: &str, mut ready: impl AsyncFnMut() -> bool) {
    for _ in 0..400 {
        if ready().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never happened: {what}");
}

impl World {
    async fn send(&self, request: Request<Body>) -> axum::response::Response {
        self.app.clone().oneshot(request).await.expect("router")
    }

    /// 元の会話へ Console の送信をする。応答は読まない (turn は裏で進む)。
    async fn start(&self, model: &str, conversation: &str, text: &str) -> axum::response::Response {
        let mut request = request(
            "POST",
            "/admin/chat/completions",
            json!({"model": model, "stream": true, "messages": [{"role": "user", "content": text}]}),
        );
        for (name, value) in [
            ("x-conversation-key", conversation),
            ("x-kotoyose-detach", "1"),
            ("x-kotoyose-events", "1"),
        ] {
            request.headers_mut().insert(name, value.parse().unwrap());
        }
        self.send(request).await
    }

    /// 元の会話で 1 turn を終わらせる。
    async fn turn(&self, model: &str, conversation: &str, text: &str) {
        let response = self.start(model, conversation, text).await;
        assert_eq!(response.status(), StatusCode::OK);
        text_body(response).await;
    }

    /// 元の会話で、道具を使った途中のまま待つ turn を始める。
    async fn hold(&self, conversation: &str, text: &str) -> axum::response::Response {
        let before = self.driver.requests().len();
        let response = self.start("main", conversation, text).await;
        assert_eq!(response.status(), StatusCode::OK);
        wait_for("the held turn", async || {
            self.driver.requests().len() > before
                && self
                    .state
                    .turns
                    .list("admin")
                    .iter()
                    .any(|turn| turn.conversation_key == conversation && turn.last_seq > MARKERS)
        })
        .await;
        response
    }

    async fn ask(&self, parent: &str, body: Value) -> axum::response::Response {
        let mut request = request("POST", &format!("/admin/chat/side/{parent}"), body);
        request
            .headers_mut()
            .insert("x-kotoyose-events", "1".parse().unwrap());
        self.send(request).await
    }

    /// 質問して、返答が終わるまで読む。サイドチャットの会話キーを返す。
    async fn question(&self, parent: &str, text: &str, request_id: &str) -> (String, String) {
        let response = self
            .ask(parent, json!({"text": text, "request_id": request_id}))
            .await;
        let status = response.status();
        let key = response
            .headers()
            .get("x-conversation-key")
            .map(|value| value.to_str().unwrap().to_owned());
        let body = text_body(response).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        (key.expect("x-conversation-key"), body)
    }

    async fn side(&self, parent: &str) -> Value {
        let response = self
            .send(request(
                "GET",
                &format!("/admin/chat/side/{parent}"),
                json!({}),
            ))
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        json_body(response).await
    }

    async fn refused(&self, parent: &str, status: StatusCode, code: &str) {
        let response = self
            .ask(parent, json!({"text": "why?", "request_id": "refused"}))
            .await;
        assert_eq!(response.status(), status);
        assert_eq!(json_body(response).await["error"]["code"], code);
    }

    async fn delete(&self, path: &str) -> StatusCode {
        self.send(request("DELETE", path, json!({}))).await.status()
    }

    async fn listed(&self) -> Vec<String> {
        let response = self
            .send(request("GET", "/admin/sessions", json!({})))
            .await;
        let body = json_body(response).await;
        let items = body["items"]
            .as_array()
            .or_else(|| body["sessions"].as_array())
            .unwrap_or_else(|| panic!("no sessions in {body}"));
        let mut keys: Vec<String> = items
            .iter()
            .map(|item| item["conversation_key"].as_str().unwrap().to_owned())
            .collect();
        keys.sort();
        keys
    }

    async fn rows(&self, conversation: &str) -> Vec<InteractionRecord> {
        history(&self.state.sessions, conversation).await
    }
}

async fn history(sessions: &SessionRepository, conversation: &str) -> Vec<InteractionRecord> {
    sessions
        .session_history(conversation, None, None, &[Some("admin")])
        .await
        .unwrap()
}

#[tokio::test]
async fn a_side_question_forks_the_parent_without_tools_and_resumes_itself() {
    a_full_round(world()).await;
}

/// 同じ往復を PostgreSQL でも通す (`KOTOYOSE_TEST_DATABASE_URL` があるときだけ)。
#[tokio::test]
async fn a_side_question_works_on_postgres() {
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return;
    };
    // 一覧の中身まで確かめるので、ほかの行が混ざらない自分用の DB を作る。
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    let name = format!("side_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    let options: sqlx::postgres::PgConnectOptions = url.parse().unwrap();
    let pool = sqlx::PgPool::connect_with(options.database(&name))
        .await
        .unwrap();
    kotoyose_storage::init_schema(&pool).await.unwrap();
    a_full_round(world_with(
        config(),
        AdminAuthConfig::new("admin", None),
        pool.into(),
        true,
    ))
    .await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
}

async fn a_full_round(world: World) {
    world.turn("main", "work", "investigate the failure").await;
    let parent = world.driver.last();
    assert!(parent.only_tools.is_none());
    assert!(parent.mcps.contains_key("tracker") && parent.mcps.len() == 2);

    let empty = world.side("work").await;
    assert_eq!(empty["supported"], true);
    assert_eq!(empty["reason"], Value::Null);
    assert_eq!(empty["side_conversation_key"], Value::Null);
    assert_eq!(empty["turns"], json!([]));
    assert_eq!(empty["turn_id"], Value::Null);

    // 本文のモデルや effort は使わない。
    let response = world
        .ask(
            "work",
            json!({"text": "what broke?", "request_id": "q1", "model": "other", "reasoning_effort": "low", "cwd": "/tmp"}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().contains_key("x-kotoyose-turn-id"));
    let side_key = response.headers()["x-conversation-key"]
        .to_str()
        .unwrap()
        .to_owned();
    let stream = text_body(response).await;
    assert_eq!(content(&stream), "answer to what broke?", "{stream}");
    assert!(stream.contains(&side_key), "{stream}");

    let first = world.driver.last();
    assert_eq!(first.only_tools, Some(vec![]));
    assert_eq!(first.model, "model-main");
    assert_eq!(first.reasoning_effort.as_deref(), Some("high"));
    assert!(first.mcps.is_empty(), "{:?}", first.mcps.keys());
    assert!(first.approvals.is_none());
    assert!(first.steer.is_none());
    assert!(first.claude_tools.is_none());
    assert!(first.oneshot.is_none());
    let TurnApproval::Policy(policy) = first.approval else {
        panic!("a side turn uses a deny-all policy");
    };
    assert!(!policy.provider_auto);
    assert_eq!(
        [
            policy.rules.read,
            policy.rules.edit,
            policy.rules.execute,
            policy.rules.other
        ],
        [Rule::Deny; 4]
    );
    let fork = first.fork_from.clone().expect("a native fork");
    assert_eq!(
        (fork.session_id.as_str(), fork.at.as_deref()),
        ("session-1", Some("ref-1"))
    );
    assert_eq!(first.resume_session_id, None);
    let system = first.system_prompt.clone().unwrap();
    assert!(system.contains("side question"), "{system}");
    assert!(system.contains("no tools"), "{system}");

    // 2 問目は、サイドチャット自身の続き。
    let (again, _) = world.question("work", "and then?", "q2").await;
    assert_eq!(again, side_key);
    let second = world.driver.last();
    assert_eq!(second.only_tools, Some(vec![]));
    assert_eq!(second.fork_from, None);
    assert_eq!(second.resume_session_id.as_deref(), Some("session-2"));

    let view = world.side("work").await;
    assert_eq!(view["side_conversation_key"], side_key);
    let turns: Vec<_> = view["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|turn| {
            (
                turn["request_id"].as_str().unwrap(),
                turn["question"].as_str().unwrap(),
                turn["response"].as_str().unwrap(),
                turn["status"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        turns,
        [
            ("q1", "what broke?", "answer to what broke?", "completed"),
            ("q2", "and then?", "answer to and then?", "completed"),
        ]
    );

    // 元の会話は変わらず、一覧にも未読にもサイドチャットは出ない。
    assert_eq!(world.rows("work").await.len(), 1);
    assert_eq!(world.listed().await, ["work"]);
    let rows = world.rows(&side_key).await;
    assert!(rows.iter().all(|row| row.metadata["side_of"] == "work"));
    assert!(rows.iter().all(|row| row.model == "main"));
    assert!(
        rows.iter()
            .all(|row| row.metadata.get("turn_settings").is_none())
    );
    let attention = json_body(
        world
            .send(request("GET", "/admin/chat/attention", json!({})))
            .await,
    )
    .await;
    assert!(
        attention["conversations"].get(&side_key).is_none(),
        "{attention}"
    );

    // 元の会話の次の turn は、サイドチャットを知らない。
    world.turn("main", "work", "continue").await;
    let next = world.driver.last();
    assert!(next.only_tools.is_none());
    assert_eq!(next.resume_session_id.as_deref(), Some("session-1"));
}

#[tokio::test]
async fn a_parent_without_a_fork_point_is_carried_as_text() {
    let world = world_with(
        config(),
        AdminAuthConfig::new("admin", None),
        StoragePool::memory(),
        false,
    );
    world.turn("main", "work", "investigate the failure").await;
    world.question("work", "what broke?", "q1").await;
    let first = world.driver.last();
    assert_eq!(first.fork_from, None);
    let system = first.system_prompt.clone().unwrap();
    assert!(system.contains("investigate the failure"), "{system}");
    assert!(
        system.contains("answer to investigate the failure"),
        "{system}"
    );
    world.question("work", "and then?", "q2").await;
    let second = world.driver.last();
    assert_eq!(second.resume_session_id.as_deref(), Some("session-2"));
    assert!(
        second
            .system_prompt
            .unwrap()
            .contains("investigate the failure")
    );
}

#[tokio::test]
async fn a_running_turn_is_shown_as_reference_without_tool_payloads() {
    let world = world();
    let held = world
        .hold(
            "work",
            concat!("hold: use sk-", "ant-REDACTMEREDACTME12345 to check"),
        )
        .await;
    // 最初の turn が実行中でも使える。完了した turn が無いので分岐はしない。
    let (side_key, _) = world.question("work", "what are you doing?", "q1").await;
    let first = world.driver.last();
    assert_eq!(first.fork_from, None);
    assert_eq!(first.resume_session_id, None);
    let sent = last_text(&first);
    assert!(sent.starts_with("<main-conversation-update>\n"));
    assert!(sent.ends_with("</main-conversation-update>\n\nwhat are you doing?"));
    assert!(
        !first
            .system_prompt
            .unwrap()
            .contains("Looking at the logs.")
    );
    for expected in [
        "hold: use [REDACTED] to check",
        "Looking at the logs.",
        "Bash",
        "Found the cause.",
    ] {
        assert!(sent.contains(expected), "{expected}: {sent}");
    }
    for hidden in ["HIDDEN-TOOL", "REDACTMEREDACTME"] {
        assert!(!sent.contains(hidden), "{hidden}: {sent}");
    }
    // 保存する本文には参考情報を混ぜない。
    let rows = world.rows(&side_key).await;
    assert_eq!(rows[0].prompt, "what are you doing?");
    assert_eq!(rows[0].metadata["messages"].as_array().unwrap().len(), 1);
    assert!(!rows[0].metadata["messages"].to_string().contains("logs"));
    // 元の turn は止まらない。
    assert_eq!(world.rows("work").await[0].status, "in_progress");

    // 2 問目は同じセッションを再開するので、最初の質問に添えた分がそのまま残っている。
    world.question("work", "how long?", "q2").await;
    let second = world.driver.last();
    assert_eq!(last_text(&second), "how long?");
    assert_eq!(second.resume_session_id.as_deref(), Some("session-2"));

    world.driver.release();
    let parent = text_body(held).await;
    assert!(content(&parent).ends_with("Found the cause."), "{parent}");
    wait_for("the parent turn to finish", async || {
        world.rows("work").await[0].status == "completed"
    })
    .await;
}

#[tokio::test]
async fn the_reference_keeps_the_newest_16_kib() {
    let world = world();
    let held = world.hold("work", "hold long: start").await;
    world.question("work", "status?", "q1").await;
    let sent = last_text(&world.driver.last());
    assert!(sent.contains("Found the cause."));
    // 古い方 (利用者の発言) は落ちる。
    assert!(!sent.contains("hold long: start"), "{}", sent.len());
    assert!(sent.len() < 16 * 1024 + 500, "{}", sent.len());
    assert!(sent.len() > 15 * 1024, "{}", sent.len());
    world.driver.release();
    text_body(held).await;
}

#[tokio::test]
async fn one_side_turn_runs_at_a_time() {
    let world = world();
    world.turn("main", "work", "start").await;
    let ask = |id: &'static str| world.ask("work", json!({"text": "hold: side", "request_id": id}));
    // 最初の質問が並行して 2 つ来ても、サイドチャットは 1 本。
    let (left, right) = tokio::join!(ask("a"), ask("b"));
    let mut statuses = [left.status(), right.status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
    let (running, refused) = if left.status() == StatusCode::OK {
        (left, right)
    } else {
        (right, left)
    };
    assert_eq!(
        json_body(refused).await["error"]["code"],
        "turn_in_progress"
    );
    let view = world.side("work").await;
    let turn_id = view["turn_id"].as_str().expect("a running turn").to_owned();
    assert_eq!(
        running.headers()["x-kotoyose-turn-id"].to_str().unwrap(),
        turn_id
    );
    assert_eq!(view["turns"].as_array().unwrap().len(), 1);
    assert_eq!(view["turns"][0]["status"], "in_progress");
    // 実行中の一覧 (ブラウザ通知の元) には出ない。
    let listed = json_body(
        world
            .send(request("GET", "/admin/chat/turns", json!({})))
            .await,
    )
    .await;
    assert!(!listed.to_string().contains(&turn_id), "{listed}");

    // 停止は通常の turn と同じ経路。
    let cancel = world
        .send(request(
            "POST",
            &format!("/admin/chat/turns/{turn_id}/cancel"),
            json!({}),
        ))
        .await;
    assert_eq!(cancel.status(), StatusCode::ACCEPTED);
    text_body(running).await;
    wait_for("the side turn to stop", async || {
        world.side("work").await["turn_id"].is_null()
    })
    .await;
}

#[tokio::test]
async fn unsupported_targets_and_consent_are_refused_with_a_reason() {
    let world = world();
    for (model, conversation, status, code) in [
        (
            "codex",
            "on-codex",
            StatusCode::CONFLICT,
            "side_unsupported_driver",
        ),
        (
            "learning",
            "on-learning",
            StatusCode::FORBIDDEN,
            "side_consent_required",
        ),
    ] {
        world.turn(model, conversation, "start").await;
        let view = world.side(conversation).await;
        assert_eq!(view["supported"], false, "{view}");
        assert_eq!(view["reason"]["code"], code, "{view}");
        let before = world.driver.requests().len();
        world.refused(conversation, status, code).await;
        assert_eq!(world.driver.requests().len(), before);
    }
    // Child で動いた会話。
    let id = world
        .state
        .sessions
        .record_received(InteractionRecord {
            conversation_key: Some("on-child".into()),
            model: "main".into(),
            api_key_name: Some("admin".into()),
            metadata: json!({"rewind_target": {"driver": "claude", "model": "model-main", "cwd": "/w", "place": "child:box"}}),
            ..Default::default()
        })
        .await
        .unwrap();
    world
        .state
        .sessions
        .record_completed(id, "ok", None, None)
        .await
        .unwrap();
    assert_eq!(
        world.side("on-child").await["reason"]["code"],
        "side_unsupported_child"
    );
    world
        .refused("on-child", StatusCode::CONFLICT, "side_unsupported_child")
        .await;

    let missing = world.side("missing").await;
    assert_eq!(missing["supported"], false);
    assert_eq!(missing["reason"]["code"], "side_parent_not_found");
    world
        .refused("missing", StatusCode::NOT_FOUND, "side_parent_not_found")
        .await;
}

#[tokio::test]
async fn a_carried_parent_without_a_finished_turn_still_needs_consent() {
    let world = world();
    // 引き継ぎで始めて、最初の turn が失敗した会話。分岐点は無いが、履歴は渡る。
    let id = world
        .state
        .sessions
        .record_received(InteractionRecord {
            conversation_key: Some("carried".into()),
            model: "learning".into(),
            api_key_name: Some("admin".into()),
            metadata: json!({"rewind_target": {"driver": "claude", "model": "model-learning", "cwd": "/w", "place": "local"}}),
            ..Default::default()
        })
        .await
        .unwrap();
    world
        .state
        .sessions
        .record_failed(id, "boom")
        .await
        .unwrap();
    let record = serde_json::from_value(json!({
        "source_session": "gone", "from": "main", "to": "learning",
        "turns_total": 1, "turns_included": 1, "tail": "secret plan", "tail_bytes": 11,
        "origins": ["console"], "place": "local", "created_at": "2026-01-01T00:00:00Z",
        "file": null, "file_reason": null, "cwd": null
    }))
    .unwrap();
    world
        .state
        .sessions
        .insert_handoff("carried", "admin", record)
        .await
        .unwrap();
    let view = world.side("carried").await;
    assert_eq!(view["reason"]["code"], "side_consent_required", "{view}");
    world
        .refused("carried", StatusCode::FORBIDDEN, "side_consent_required")
        .await;
    assert!(world.driver.requests().is_empty());
}

#[tokio::test]
async fn a_side_chat_refuses_everything_that_belongs_to_the_main_conversation() {
    let world = world();
    world.turn("main", "work", "start").await;
    let (side_key, _) = world.question("work", "q", "q1").await;

    // サイドチャットのサイドチャット。
    world
        .refused(&side_key, StatusCode::CONFLICT, "side_of_side")
        .await;
    assert_eq!(
        world.side(&side_key).await["reason"]["code"],
        "side_of_side"
    );

    // 添付と、本文の誤り。
    for (body, code) in [
        (
            json!({"text": "q", "request_id": "f", "files": ["x"]}),
            "side_files_unsupported",
        ),
        (
            json!({"text": "   ", "request_id": "e"}),
            "side_invalid_request",
        ),
        (
            json!({"text": "a".repeat(32 * 1024 + 1), "request_id": "e"}),
            "side_invalid_request",
        ),
        (json!({"text": "q"}), "side_invalid_request"),
        (
            json!({"text": "q", "request_id": "r".repeat(129)}),
            "side_invalid_request",
        ),
    ] {
        let response = world.ask("work", body).await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{code}"
        );
        assert_eq!(json_body(response).await["error"]["code"], code);
    }
    let response = world
        .ask(
            "work",
            json!({"text": "a".repeat(32 * 1024), "request_id": "max"}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    text_body(response).await;

    // 同じ request_id の送り直しは、質問を増やさない。
    let before = world.rows(&side_key).await.len();
    let resent = world
        .ask("work", json!({"text": "q", "request_id": "q1"}))
        .await;
    assert_eq!(resent.status(), StatusCode::OK);
    assert_eq!(content(&text_body(resent).await), "answer to q");
    assert_eq!(world.rows(&side_key).await.len(), before);

    // 通常の送信・キュー・やることメモは、サイドチャットの会話には使えない。
    let requests = world.driver.requests().len();
    let direct = world.start("main", &side_key, "use tools").await;
    assert_eq!(direct.status(), StatusCode::CONFLICT);
    assert_eq!(world.driver.requests().len(), requests);
    let queued = world
        .send(request(
            "POST",
            &format!("/admin/chat/queue/{side_key}"),
            json!({"content": "later", "settings": {"model": "main"}}),
        ))
        .await;
    assert_eq!(queued.status(), StatusCode::CONFLICT);
    assert_eq!(json_body(queued).await["error"]["code"], "side_chat");
    let memo = world
        .send(request(
            "POST",
            &format!("/admin/chat/memo/{side_key}"),
            json!({"text": "later", "kind": "todo"}),
        ))
        .await;
    assert_eq!(memo.status(), StatusCode::CONFLICT);

    // 実行中のサイドチャットへの途中指示。
    let running = world
        .ask("work", json!({"text": "hold: side", "request_id": "h"}))
        .await;
    let turn_id = running.headers()["x-kotoyose-turn-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let steer = world
        .send(request(
            "POST",
            &format!("/admin/chat/turns/{turn_id}/steer"),
            json!({"text": "also this", "request_id": "s1"}),
        ))
        .await;
    assert_eq!(steer.status(), StatusCode::CONFLICT);
    assert_eq!(json_body(steer).await["error"]["code"], "not_steerable");
    world.driver.release();
    text_body(running).await;
}

#[tokio::test]
async fn deleting_the_side_chat_or_its_parent_cleans_up() {
    let world = world();
    world.turn("main", "work", "start").await;
    let (first, _) = world.question("work", "q", "q1").await;
    assert_eq!(
        world.delete("/admin/chat/side/work").await,
        StatusCode::NO_CONTENT
    );
    assert!(world.rows(&first).await.is_empty());
    assert_eq!(
        world.side("work").await["side_conversation_key"],
        Value::Null
    );
    assert_eq!(world.rows("work").await.len(), 1);
    // 無いものを消しても成功する。
    assert_eq!(
        world.delete("/admin/chat/side/work").await,
        StatusCode::NO_CONTENT
    );

    // 新しく始め直せて、また元の会話から分岐する。
    let (second, _) = world.question("work", "q", "q1").await;
    assert_ne!(second, first);
    assert!(world.driver.last().fork_from.is_some());

    // 元の会話を消すと、実行中のサイドチャットも取り消して消える。
    let running = world
        .ask("work", json!({"text": "hold: side", "request_id": "h"}))
        .await;
    assert_eq!(running.status(), StatusCode::OK);
    assert_eq!(
        world.delete("/admin/sessions/work").await,
        StatusCode::NO_CONTENT
    );
    assert!(world.rows("work").await.is_empty());
    assert!(world.rows(&second).await.is_empty());
    assert!(
        world
            .state
            .sessions
            .side_chat_keys("work", "admin")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        world
            .state
            .sessions
            .handoff(&second, "admin")
            .await
            .unwrap()
            .is_none()
    );
    let stopped = text_body(running).await;
    assert!(stopped.contains("cancelled"), "{stopped}");
}

#[tokio::test]
async fn a_partial_delete_removes_the_side_chat_only_when_nothing_is_left() {
    let world = world();
    world.turn("main", "work", "start").await;
    let (side_key, _) = world.question("work", "q", "q1").await;
    // 該当の無い部分削除は、何も消さない。
    assert_eq!(
        world.delete("/admin/sessions/work?provider=nobody").await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(world.rows(&side_key).await.len(), 1);
    let provider = world.rows("work").await[0].provider.clone().unwrap();
    assert_eq!(
        world
            .delete(&format!("/admin/sessions/work?provider={provider}"))
            .await,
        StatusCode::NO_CONTENT
    );
    assert!(world.rows("work").await.is_empty());
    assert!(world.rows(&side_key).await.is_empty());
}

#[tokio::test]
async fn side_endpoints_require_admin_and_writes_require_csrf() {
    let world = world_with(
        config(),
        AdminAuthConfig::new("admin", Some("test-token".into())),
        StoragePool::memory(),
        true,
    );
    for method in ["GET", "POST", "DELETE"] {
        let bare = Request::builder()
            .method(method)
            .uri("http://localhost/admin/chat/side/work")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"text":"q","request_id":"r"}"#))
            .unwrap();
        assert_eq!(
            world.send(bare).await.status(),
            StatusCode::UNAUTHORIZED,
            "{method}"
        );
    }
    let open = world_with(
        config(),
        AdminAuthConfig::new("admin", None),
        StoragePool::memory(),
        true,
    );
    for method in ["POST", "DELETE"] {
        let mut forged = request(
            method,
            "/admin/chat/side/work",
            json!({"text": "q", "request_id": "r"}),
        );
        forged.headers_mut().remove("x-kotoyose-admin");
        assert_eq!(
            open.send(forged).await.status(),
            StatusCode::FORBIDDEN,
            "{method}"
        );
    }
}

/// `side_of` はサーバーだけが書く。外から本文の `metadata` で送っても、通常の会話のまま。
#[tokio::test]
async fn a_client_cannot_mark_its_conversation_as_a_side_chat() {
    let world = world();
    let mut request = request(
        "POST",
        "/admin/chat/completions",
        json!({
            "model": "main",
            "messages": [{"role": "user", "content": "hi"}],
            "metadata": {"side_of": "work"},
            "side_of": "work",
        }),
    );
    request
        .headers_mut()
        .insert("x-conversation-key", "forged".parse().unwrap());
    let response = world.send(request).await;
    assert_eq!(response.status(), StatusCode::OK);
    text_body(response).await;
    wait_for("the turn to be recorded", async || {
        world
            .rows("forged")
            .await
            .first()
            .is_some_and(|row| row.status == "completed")
    })
    .await;
    assert!(
        world.rows("forged").await[0]
            .metadata
            .get("side_of")
            .is_none()
    );
    assert_eq!(world.listed().await, ["forged"]);
}

/// Console のモデルと場所の組み合わせ (一時 alias) で動いた会話も、同じモデル・effort・作業フォルダに固定し、
/// toolset の skill と MCP は渡さない。
#[tokio::test]
async fn a_composed_selection_is_pinned_without_its_toolset() {
    let folder = tempfile::tempdir().unwrap();
    let skill = folder.path().join("SKILL.md");
    std::fs::write(&skill, "---\nname: secret-skill\n---\nSKILL-BODY\n").unwrap();
    let work = folder.path().canonicalize().unwrap();
    let work = work.to_str().unwrap();
    let mut config = config();
    config.places.insert(
        "host".into(),
        Place {
            on: Machine::Host,
            isolation: Default::default(),
            cwd: Some(work.into()),
            roots: Vec::new(),
            description: None,
        },
    );
    config.models.insert(
        "claude/model-picked".into(),
        ModelOverride {
            connections: vec!["claude".into()],
            efforts: vec!["low".into(), "high".into()],
            ..ModelOverride::default()
        },
    );
    config.skills.insert(
        "secret-skill".into(),
        SkillDef {
            path: Some(skill.to_str().unwrap().into()),
            description: Some("SKILL-DESCRIPTION".into()),
        },
    );
    config.toolsets.insert(
        "tools".into(),
        Toolset {
            skills: vec!["secret-skill".into()],
            mcps: vec!["tracker".into()],
            skills_mode: SkillsMode::Inline,
            ..Toolset::default()
        },
    );
    config.validate().expect("fixture config");
    let world = world_with(
        config,
        AdminAuthConfig::new("admin", None),
        StoragePool::memory(),
        true,
    );
    let mut chat = request(
        "POST",
        "/admin/chat/completions",
        json!({
            "model": "claude/model-picked",
            "stream": true,
            "selection": {"model": "claude/model-picked", "place": "host", "effort": "low", "toolset": "tools"},
            "messages": [{"role": "user", "content": "start"}],
        }),
    );
    for (name, value) in [("x-conversation-key", "work"), ("x-kotoyose-detach", "1")] {
        chat.headers_mut().insert(name, value.parse().unwrap());
    }
    let response = world.send(chat).await;
    assert_eq!(response.status(), StatusCode::OK);
    text_body(response).await;
    let parent = world.driver.last();
    assert!(parent.mcps.contains_key("tracker"));
    assert!(parent.system_prompt.unwrap().contains("SKILL-BODY"));

    world.question("work", "q", "q1").await;
    let side = world.driver.last();
    assert_eq!(side.model, "model-picked");
    assert_eq!(side.reasoning_effort.as_deref(), Some("low"));
    assert_eq!(side.cwd.as_deref(), Some(work));
    assert!(side.mcps.is_empty());
    assert!(side.read_only_mounts.is_empty());
    let system = side.system_prompt.unwrap();
    assert!(!system.contains("SKILL"), "{system}");
    assert!(side.fork_from.is_some(), "{system}");
    // 道具の無い会話は、作業フォルダに何も書かず、会話の設定も残さない。
    assert!(!folder.path().join(".kotoyose").exists());
}

/// openai は分岐が無いので、元の会話の履歴をメッセージで渡し、2 問目には自分の往復も足す。
#[tokio::test]
async fn an_openai_parent_passes_its_history_as_messages() {
    let mut config = config();
    config.connections.insert(
        "local".into(),
        Connection {
            driver: Driver::Openai,
            auth: AuthConfig::LocalLlm {
                base_url: "http://localhost:9".into(),
            },
            ..connection(Driver::Openai, DataPolicy::NoTraining)
        },
    );
    config.aliases.insert(
        "open".into(),
        Alias {
            connection: "local".into(),
            model: "model-open".into(),
            ..Alias::default()
        },
    );
    config.validate().expect("fixture config");
    let world = world_with(
        config,
        AdminAuthConfig::new("admin", None),
        StoragePool::memory(),
        false,
    );
    world.turn("open", "work", "first question").await;
    world.question("work", "side one", "q1").await;
    let history = |req: &TurnRequest| -> Vec<String> {
        req.messages
            .iter()
            .map(|message| match &message.content {
                kotoyose_protocol::MessageContent::Text(text) => {
                    format!("{}: {text}", message.role)
                }
                other => format!("{other:?}"),
            })
            .collect()
    };
    let first = world.driver.last();
    assert_eq!(first.only_tools, Some(vec![]));
    assert_eq!(
        history(&first),
        [
            "user: first question",
            "assistant: answer to first question",
            "user: side one"
        ]
    );
    world.question("work", "side two", "q2").await;
    assert_eq!(
        history(&world.driver.last()),
        [
            "user: first question",
            "assistant: answer to first question",
            "user: side one",
            "assistant: answer to side one",
            "user: side two"
        ]
    );
}

/// 作業フォルダのある Claude の会話では読み取り系を、許したときだけ Web 検索も使える。
#[tokio::test]
async fn reading_and_web_search_are_the_only_tools() {
    let folder = tempfile::tempdir().unwrap();
    let mut config = config();
    config.aliases.get_mut("main").unwrap().cwd = Some(folder.path().to_str().unwrap().into());
    let world = world_with(
        config,
        AdminAuthConfig::new("admin", None),
        StoragePool::memory(),
        true,
    );
    world.turn("main", "work", "start").await;
    let connections = world.side("work").await["model"]["options"][0]["connections"].clone();
    assert_eq!(connections[0]["files"], true, "{connections}");
    assert_eq!(connections[0]["web_search"], true, "{connections}");

    world.question("work", "read it", "q1").await;
    let reading = world.driver.last();
    assert_eq!(
        reading.only_tools.unwrap(),
        ["Read", "Grep", "Glob"].map(str::to_owned)
    );
    assert!(reading.mcps.is_empty() && reading.approvals.is_none());
    let system = reading.system_prompt.unwrap();
    assert!(system.contains("Read, Grep, Glob"), "{system}");

    let response = world
        .ask(
            "work",
            json!({"text": "look it up", "request_id": "q2", "web_search": true}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    text_body(response).await;
    assert_eq!(
        world.driver.last().only_tools.unwrap(),
        ["Read", "Grep", "Glob", "WebSearch"].map(str::to_owned)
    );
}

/// 続きの質問には、元の会話がその間に進んだ分だけを添える。
#[tokio::test]
async fn a_later_question_learns_what_the_main_conversation_did_since() {
    let world = world();
    world.turn("main", "work", "first task").await;
    world.question("work", "side one", "q1").await;
    assert_eq!(last_text(&world.driver.last()), "side one");

    world.turn("main", "work", "second task").await;
    let (key, _) = world.question("work", "side two", "q2").await;
    let sent = last_text(&world.driver.last());
    assert!(sent.contains("User: second task"), "{sent}");
    assert!(sent.contains("answer to second task"), "{sent}");
    assert!(!sent.contains("first task"), "{sent}");
    assert_eq!(world.rows(&key).await[1].prompt, "side two");

    // 伝え終わった分は繰り返さない。
    world.question("work", "side three", "q3").await;
    assert_eq!(last_text(&world.driver.last()), "side three");

    // 実行中に聞いた turn は、終わった後にもう一度、終わった姿で伝える。
    let held = world.hold("work", "hold third task").await;
    world.question("work", "side four", "q4").await;
    let sent = last_text(&world.driver.last());
    assert!(sent.contains("has a turn in progress"), "{sent}");
    assert!(!sent.contains("second task"), "{sent}");
    world.driver.release();
    text_body(held).await;
    world.question("work", "side five", "q5").await;
    let sent = last_text(&world.driver.last());
    assert!(sent.contains("User: hold third task"), "{sent}");
    assert!(!sent.contains("has a turn in progress"), "{sent}");
}
