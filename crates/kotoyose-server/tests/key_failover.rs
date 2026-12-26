//! 複数キー接続の切り替え: 偽の OpenAI 互換サーバーに実際の openai driver をつなぎ、
//! 429 / 402 / 401 でのキーの渡り方、cooldown の鍵、combo の候補、伏せ字を確かめる。
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, Request, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use http_body_util::BodyExt;
use kotoyose_domain::{
    Alias, ApiKeyEntry, AuthConfig, ComboCandidate, Compose, ConfigV2, Connection, DataPolicy,
    Driver, Machine, Place, Placement, Pool, approval::PresetId,
};
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::{SecretStore, StoragePool};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const ENV_NAME: &str = "KEY_FAILOVER_TEST_CI_KEY";
const ENV_VALUE: &str = "sk-env-only-value";

type Rule = Arc<dyn Fn(&str, &str) -> Reply + Send + Sync>;

/// 受けた (キーの値, モデル) と、その応答を決める関数。
#[derive(Clone)]
struct Upstream {
    calls: Arc<Mutex<Vec<(String, String)>>>,
    rule: Rule,
}

#[derive(Clone)]
enum Reply {
    Ok(&'static str),
    Status(u16, Option<u64>),
    /// 200 で始まり、最初の SSE がエラー。
    Sse(&'static str),
    /// 応答ヘッダー付きの成功。
    OkWith(&'static str, &'static [(&'static str, &'static str)]),
    /// 応答ヘッダー付きの失敗。
    StatusWith(u16, &'static [(&'static str, &'static str)]),
}

fn with_headers(
    mut response: Response,
    headers: &'static [(&'static str, &'static str)],
) -> Response {
    for (name, value) in headers {
        response.headers_mut().insert(*name, value.parse().unwrap());
    }
    response
}

async fn upstream_handler(
    State(upstream): State<Upstream>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let key = headers["authorization"]
        .to_str()
        .unwrap()
        .trim_start_matches("Bearer ")
        .to_owned();
    let model = serde_json::from_str::<Value>(&body).unwrap()["model"]
        .as_str()
        .unwrap()
        .to_owned();
    let reply = (upstream.rule)(&key, &model);
    upstream.calls.lock().unwrap().push((key, model));
    match reply {
        Reply::Ok(text) => (
            [("content-type", "text/event-stream")],
            format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({"choices":[{"delta":{"content":text}}]})
            ),
        )
            .into_response(),
        Reply::OkWith(text, headers) => with_headers(
            (
                [("content-type", "text/event-stream")],
                format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    json!({"choices":[{"delta":{"content":text}}]})
                ),
            )
                .into_response(),
            headers,
        ),
        Reply::StatusWith(code, headers) => {
            with_headers(StatusCode::from_u16(code).unwrap().into_response(), headers)
        }
        Reply::Sse(error) => (
            [("content-type", "text/event-stream")],
            format!("data: {error}\n\n"),
        )
            .into_response(),
        Reply::Status(code, retry_after) => {
            let mut response = StatusCode::from_u16(code).unwrap().into_response();
            if let Some(seconds) = retry_after {
                response
                    .headers_mut()
                    .insert("retry-after", seconds.to_string().parse().unwrap());
            }
            response
        }
    }
}

/// `/models` の確認。`sk-sub` だけ通す。
async fn models_handler(headers: HeaderMap) -> StatusCode {
    if headers["authorization"] == "Bearer sk-sub" {
        StatusCode::OK
    } else {
        StatusCode::UNAUTHORIZED
    }
}

struct Harness {
    state: Arc<AppState>,
    app: Router,
    calls: Arc<Mutex<Vec<(String, String)>>>,
    _secrets: tempfile::TempDir,
}

impl Harness {
    fn keys_called(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.0.clone())
            .collect()
    }
}

fn connection(
    base_url: &str,
    provider: &str,
    keys: Option<Vec<ApiKeyEntry>>,
    secret: Option<&str>,
) -> Connection {
    Connection {
        driver: Driver::Openai,
        auth: AuthConfig::ApiKey {
            secret: secret.map(str::to_owned),
            env: None,
            base_url: Some(base_url.into()),
            keys,
        },
        on: Placement::Local,
        provider: Some(provider.into()),
        data_policy: DataPolicy::NoTraining,
        show_quota: false,
        artifacts: false,
        env: Default::default(),
    }
}

fn entry(name: &str, secret: Option<&str>, env: Option<&str>) -> ApiKeyEntry {
    ApiKeyEntry {
        name: name.into(),
        secret: secret.map(str::to_owned),
        env: env.map(str::to_owned),
    }
}

fn combo_alias(combo: &str) -> Alias {
    Alias {
        compose: Some(Compose {
            model: combo.into(),
            effort: None,
            toolset: None,
            place: "host".into(),
            approval: Some(PresetId::ReadOnly),
        }),
        ..Alias::default()
    }
}

fn candidate(model: &str, connection: Option<&str>, key: Option<&str>) -> ComboCandidate {
    ComboCandidate {
        model: model.into(),
        effort: None,
        connection: connection.map(str::to_owned),
        key: key.map(str::to_owned),
    }
}

/// `router` は main / sub / ci (環境変数) の 3 本、`solo` は 1 本のキー。
async fn harness(
    rule: impl Fn(&str, &str) -> Reply + Send + Sync + 'static,
    pools: Vec<(&str, Vec<ComboCandidate>)>,
) -> Harness {
    let upstream = Upstream {
        calls: Arc::default(),
        rule: Arc::new(rule),
    };
    let calls = upstream.calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route("/v1/chat/completions", post(upstream_handler))
                .route("/v1/models", get(models_handler))
                .with_state(upstream),
        )
        .await
        .unwrap();
    });
    // SAFETY: このテストだけが使う名前で、並列のテストも同じ値を書く。
    unsafe { std::env::set_var(ENV_NAME, ENV_VALUE) };
    let dir = tempfile::tempdir().unwrap();
    let store = SecretStore::new(dir.path().join("secrets.json"), [7; 32]);
    for (name, value) in [
        ("r-main", "sk-main"),
        ("r-sub", "sk-sub"),
        ("solo-key", "sk-solo"),
    ] {
        store.set(name, value, None).unwrap();
    }
    let mut config = ConfigV2::default();
    config.connections.insert(
        "router".into(),
        connection(
            &base,
            "openrouter",
            Some(vec![
                entry("main", Some("r-main"), None),
                entry("sub", Some("r-sub"), None),
                entry("ci", None, Some(ENV_NAME)),
                entry("ghost", None, Some("KEY_FAILOVER_TEST_UNSET_KEY")),
            ]),
            None,
        ),
    );
    config.connections.insert(
        "solo".into(),
        connection(&base, "groq", None, Some("solo-key")),
    );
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
    for model in ["openrouter/m", "openrouter/other", "groq/g"] {
        config.models.insert(model.into(), Default::default());
    }
    // 保存済みの alias: router (複数キー) と solo (1 本)。
    for (name, connection, model) in [
        ("chat", "router", "m"),
        ("chat-other", "router", "other"),
        ("single", "solo", "g"),
    ] {
        config.aliases.insert(
            name.into(),
            Alias {
                connection: connection.into(),
                model: model.into(),
                place: Placement::Local,
                ..Alias::default()
            },
        );
    }
    for (name, candidates) in pools {
        config.pools.insert(
            format!("{name}-combo"),
            Pool {
                candidates,
                ..Pool::default()
            },
        );
        config
            .aliases
            .insert(name.into(), combo_alias(&format!("{name}-combo")));
    }
    config.clients.insert(
        "caller".into(),
        kotoyose_domain::ClientPolicy {
            aliases: vec!["chat".into()],
            places: vec![Placement::Local],
            max_surface: kotoyose_domain::Surface::Read,
            ..Default::default()
        },
    );
    let state = AppState::new(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        Some(store),
    );
    let app = build_router(state.clone());
    Harness {
        state,
        app,
        calls,
        _secrets: dir,
    }
}

fn turn(model: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("http://localhost/admin/chat/completions")
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1")
        .header("content-type", "application/json")
        .header("x-conversation-key", "c1")
        .header("x-kotoyose-events", "1")
        .body(Body::from(
            json!({"model": model, "stream": true, "messages": [{"role": "user", "content": "hi"}]})
                .to_string(),
        ))
        .unwrap()
}

async fn send(h: &Harness, request: Request<Body>) -> (StatusCode, HeaderMap, String) {
    let response = h.app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = String::from_utf8(body.collect().await.unwrap().to_bytes().to_vec()).unwrap();
    (parts.status, parts.headers, body)
}

async fn cooldown_keys(h: &Harness) -> Vec<String> {
    let mut keys: Vec<_> = h
        .state
        .pool_state
        .read()
        .await
        .iter()
        .filter(|(_, state)| state.cooldown_until.is_some())
        .map(|(key, _)| key.clone())
        .collect();
    keys.sort();
    keys
}

fn rate_limits(main: Reply) -> impl Fn(&str, &str) -> Reply {
    move |key, _| {
        if key == "sk-main" {
            main.clone()
        } else {
            Reply::Ok("hi")
        }
    }
}

#[tokio::test]
async fn a_rate_limited_key_hands_the_same_turn_to_the_next_key() {
    let h = harness(rate_limits(Reply::Status(429, Some(60))), vec![]).await;
    let (status, headers, body) = send(&h, turn("chat")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("hi") && !body.contains("rate_limited"),
        "{body}"
    );
    assert_eq!(h.keys_called(), ["sk-main", "sk-sub"]);
    // 切り替えても alias・会話は同じ。
    assert_eq!(headers["x-resolved-model"], "chat");
    assert!(
        h.state
            .sessions
            .get_session_detail("c1", None, None, Some("admin"))
            .await
            .unwrap()
            .is_some()
    );
    // 429 はそのキーとモデルの組だけを休ませる。
    assert_eq!(cooldown_keys(&h).await, ["router#main|openrouter/m"]);
    let until = h.state.pool_state.read().await["router#main|openrouter/m"]
        .cooldown_until
        .unwrap();
    assert!(until > chrono::Utc::now() + chrono::Duration::seconds(50));
    // 次のターンは cooldown 中の main を飛ばす。別のモデルでは main を使う。
    let _ = send(&h, turn("chat")).await;
    assert_eq!(h.keys_called()[2..], ["sk-sub"]);
    let _ = send(&h, turn("chat-other")).await;
    assert_eq!(h.keys_called()[3..], ["sk-main", "sk-sub"]);
}

#[tokio::test]
async fn the_resume_key_does_not_change_when_the_key_changes() {
    let h = harness(rate_limits(Reply::Status(429, None)), vec![]).await;
    let (_, first, _) = send(&h, turn("chat")).await;
    // main が cooldown 中の 2 回目は最初から sub。名前も会話も同じ。
    let (_, second, _) = send(&h, turn("chat")).await;
    assert_eq!(first["x-resolved-model"], second["x-resolved-model"]);
    assert_eq!(first["x-session-event"], "created");
    assert_eq!(second["x-session-event"], "resumed");
    assert_eq!(h.keys_called(), ["sk-main", "sk-sub", "sk-sub"]);
}

#[tokio::test]
async fn credits_exhaustion_rests_the_whole_key_for_every_model() {
    let h = harness(rate_limits(Reply::Status(402, None)), vec![]).await;
    let (status, _, body) = send(&h, turn("chat")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(h.keys_called(), ["sk-main", "sk-sub"]);
    assert_eq!(cooldown_keys(&h).await, ["router#main|*"]);
    let until = h.state.pool_state.read().await["router#main|*"]
        .cooldown_until
        .unwrap();
    assert!(until > chrono::Utc::now() + chrono::Duration::minutes(55));
    // 別のモデルでも main は使わない。
    let _ = send(&h, turn("chat-other")).await;
    assert_eq!(h.keys_called()[2..], ["sk-sub"]);
}

#[tokio::test]
async fn a_402_retry_after_sets_the_length_of_the_rest() {
    let h = harness(rate_limits(Reply::Status(402, Some(120))), vec![]).await;
    let _ = send(&h, turn("chat")).await;
    let until = h.state.pool_state.read().await["router#main|*"]
        .cooldown_until
        .unwrap();
    assert!(until < chrono::Utc::now() + chrono::Duration::minutes(5));
}

#[tokio::test]
async fn a_rejected_key_does_not_move_on_and_is_recorded_per_key() {
    let h = harness(rate_limits(Reply::Status(401, None)), vec![]).await;
    let (status, _, _) = send(&h, turn("chat")).await;
    assert_ne!(status, StatusCode::OK);
    assert_eq!(h.keys_called(), ["sk-main"]);
    assert!(cooldown_keys(&h).await.is_empty());
    assert_eq!(
        h.state.key_usage.read().await["router#main"].status,
        kotoyose_server::KeyStatus::Rejected
    );
    // 接続単位の auth_failures には入れない。
    let (_, _, rows) = send(
        &h,
        Request::builder()
            .uri("http://localhost/admin/connections")
            .header("x-kotoyose-admin", "1")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let rows: Value = serde_json::from_str(&rows).unwrap();
    let router = rows["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "router")
        .unwrap();
    assert_ne!(router["state"]["auth"], "logged_out");
    // 成功すると rejected が消える。
    let ok = harness(|_, _| Reply::Ok("hi"), vec![]).await;
    ok.state.key_usage.write().await.insert(
        "router#main".into(),
        kotoyose_server::KeyUsage {
            status: kotoyose_server::KeyStatus::Rejected,
            ..Default::default()
        },
    );
    let _ = send(&ok, turn("chat")).await;
    assert_eq!(
        ok.state.key_usage.read().await["router#main"].status,
        kotoyose_server::KeyStatus::Ok
    );
}

#[tokio::test]
async fn every_key_resting_fails_the_alias_and_skips_the_combo_member() {
    let h = harness(
        |_, _| Reply::Ok("hi"),
        vec![(
            "free",
            vec![
                candidate("openrouter/m", None, None),
                candidate("groq/g", None, None),
            ],
        )],
    )
    .await;
    {
        let mut states = h.state.pool_state.write().await;
        for key in ["main", "sub", "ci"] {
            states
                .entry(format!("router#{key}|openrouter/m"))
                .or_default()
                .cooldown_until = Some(chrono::Utc::now() + chrono::Duration::minutes(5));
        }
    }
    let (status, _, body) = send(&h, turn("free")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(h.keys_called(), ["sk-solo"]);
    assert!(body.contains(r#""model_ref":"groq/g""#), "{body}");
    let (status, _, _) = send(&h, turn("chat")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn one_model_with_two_keys_stays_two_combo_members() {
    let h = harness(
        rate_limits(Reply::Status(429, None)),
        vec![
            (
                "pair",
                vec![
                    candidate("openrouter/m", Some("router"), Some("main")),
                    candidate("openrouter/m", Some("router"), Some("sub")),
                ],
            ),
            (
                "pinned",
                vec![candidate("openrouter/m", Some("router"), Some("main"))],
            ),
        ],
    )
    .await;
    let (status, headers, body) = send(&h, turn("pair")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(h.keys_called(), ["sk-main", "sk-sub"]);
    // 一時 alias 名にキーは入らない。
    assert!(
        !headers["x-resolved-model"]
            .to_str()
            .unwrap()
            .contains("main")
    );
    assert!(
        !headers["x-resolved-model"]
            .to_str()
            .unwrap()
            .contains("sub")
    );
    // キーを指定した候補は、そのキーだけを使い、接続の中の切り替えをしない。
    let h2 = harness(
        rate_limits(Reply::Status(429, None)),
        vec![(
            "pinned",
            vec![candidate("openrouter/m", Some("router"), Some("main"))],
        )],
    )
    .await;
    let (status, _, _) = send(&h2, turn("pinned")).await;
    assert!(status.is_server_error(), "{status}");
    assert_eq!(h2.keys_called(), ["sk-main"]);
}

#[tokio::test]
async fn a_single_key_connection_behaves_as_before() {
    let h = harness(|_, _| Reply::Status(429, Some(60)), vec![]).await;
    let (status, _, _) = send(&h, turn("single")).await;
    assert_ne!(status, StatusCode::OK);
    assert_eq!(h.keys_called(), ["sk-solo"]);
    // alias は cooldown を記録しない (今までどおり)。
    assert!(cooldown_keys(&h).await.is_empty());
}

#[tokio::test]
async fn a_single_key_combo_member_uses_the_plain_cooldown_key() {
    let h = harness(
        |_, _| Reply::Status(429, None),
        vec![("one", vec![candidate("groq/g", None, None)])],
    )
    .await;
    let _ = send(&h, turn("one")).await;
    assert_eq!(cooldown_keys(&h).await, ["solo|groq/g"]);
}

#[tokio::test]
async fn key_secrets_from_the_environment_never_reach_the_output() {
    // 使わないキー (ci) の環境変数の値が上流の応答に混ざっても、伏せ字になる。
    let h = harness(|_, _| Reply::Ok("the key is sk-env-only-value ok"), vec![]).await;
    let (status, _, body) = send(&h, turn("chat")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(ENV_VALUE), "{body}");
    assert!(body.contains("the key is"), "{body}");
}

#[tokio::test]
async fn a_failure_that_is_not_a_key_limit_skips_the_rest_of_the_keys() {
    let pools = || {
        vec![(
            "mixed",
            vec![
                candidate("openrouter/m", None, None),
                candidate("groq/g", None, None),
            ],
        )]
    };
    // combo: 500 は次の候補へ進み、同じ alias の残りのキーは試さない。
    let h = harness(
        |key, _| {
            if key == "sk-solo" {
                Reply::Ok("hi")
            } else {
                Reply::Status(500, None)
            }
        },
        pools(),
    )
    .await;
    let (status, _, body) = send(&h, turn("mixed")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(h.keys_called(), ["sk-main", "sk-solo"]);
    // alias: 500 ではやり直さない。
    let h = harness(|_, _| Reply::Status(500, None), vec![]).await;
    let (status, _, _) = send(&h, turn("chat")).await;
    assert!(status.is_server_error(), "{status}");
    assert_eq!(h.keys_called(), ["sk-main"]);
}

#[tokio::test]
async fn reconfirming_a_key_list_checks_every_key_and_records_each_result() {
    let h = harness(|_, _| Reply::Ok("hi"), vec![]).await;
    h.state.key_usage.write().await.insert(
        "router#sub".into(),
        kotoyose_server::KeyUsage {
            status: kotoyose_server::KeyStatus::Rejected,
            ..Default::default()
        },
    );
    let (status, _, body) = send(
        &h,
        Request::builder()
            .uri("http://localhost/admin/connections")
            .header("x-kotoyose-admin", "1")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows: Value = serde_json::from_str(&body).unwrap();
    let router = rows["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "router")
        .unwrap();
    // 1 本でも通れば接続は ok。拒否された印は、通ったキーで消える。
    assert_eq!(router["state"]["auth"], "ok");
    let usage = h.state.key_usage.read().await;
    assert_eq!(
        usage["router#main"].status,
        kotoyose_server::KeyStatus::Rejected
    );
    assert_eq!(usage["router#sub"].status, kotoyose_server::KeyStatus::Ok);
}

fn detached(model: &str) -> Request<Body> {
    let mut request = turn(model);
    request
        .headers_mut()
        .insert("x-kotoyose-detach", "1".parse().unwrap());
    request
}

#[tokio::test]
async fn a_detached_turn_switches_from_the_prepared_key_to_the_next() {
    let h = harness(rate_limits(Reply::Status(429, None)), vec![]).await;
    let (status, _, body) = send(&h, detached("chat")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("hi"), "{body}");
    assert_eq!(h.keys_called(), ["sk-main", "sk-sub"]);
    assert_eq!(cooldown_keys(&h).await, ["router#main|openrouter/m"]);
}

#[tokio::test]
async fn a_first_event_limit_switches_keys_and_rests_by_kind() {
    let h = harness(
        rate_limits(Reply::Sse(r#"{"error":{"message":"rate limit exceeded"}}"#)),
        vec![],
    )
    .await;
    let (status, _, body) = send(&h, turn("chat")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("hi") && !body.contains("rate_limited"),
        "{body}"
    );
    assert_eq!(h.keys_called(), ["sk-main", "sk-sub"]);
    assert_eq!(cooldown_keys(&h).await, ["router#main|openrouter/m"]);
    let h = harness(
        rate_limits(Reply::Sse(
            r#"{"error":{"code":402,"message":"Insufficient credits"}}"#,
        )),
        vec![],
    )
    .await;
    let (status, _, body) = send(&h, turn("chat")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(h.keys_called(), ["sk-main", "sk-sub"]);
    assert_eq!(cooldown_keys(&h).await, ["router#main|*"]);
}

#[tokio::test]
async fn a_key_that_started_resting_while_queued_is_not_used() {
    let cell: Arc<std::sync::OnceLock<Arc<AppState>>> = Arc::default();
    let hook = cell.clone();
    let h = harness(
        move |key, _| {
            if key == "sk-main" {
                // main が失敗した直後に、別の turn が sub を休ませた状況。
                let state = hook.get().unwrap();
                state
                    .pool_state
                    .try_write()
                    .unwrap()
                    .entry("router#sub|*".into())
                    .or_default()
                    .cooldown_until = Some(chrono::Utc::now() + chrono::Duration::minutes(5));
                Reply::Status(429, None)
            } else {
                Reply::Ok("hi")
            }
        },
        vec![],
    )
    .await;
    cell.set(h.state.clone()).ok();
    let (status, _, body) = send(&h, turn("chat")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // sub は飛ばし、次の ci を使う。
    assert_eq!(h.keys_called(), ["sk-main", ENV_VALUE]);
}

#[tokio::test]
async fn a_key_without_a_value_is_skipped_and_named_in_the_503() {
    let h = harness(|_, _| Reply::Ok("hi"), vec![]).await;
    {
        let mut states = h.state.pool_state.write().await;
        for key in ["main", "sub", "ci"] {
            states
                .entry(format!("router#{key}|openrouter/m"))
                .or_default()
                .cooldown_until = Some(chrono::Utc::now() + chrono::Duration::minutes(5));
        }
    }
    let (status, _, body) = send(&h, turn("chat")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(h.keys_called().is_empty(), "no keyless request");
    assert!(
        body.contains("no available API keys for 'chat'")
            && body.contains("openrouter/m (key ghost): no value")
            && body.contains("openrouter/m (key main): cooling down until"),
        "{body}"
    );
    // client には手掛かりを返さない。
    let (_, key) = h.state.api_keys.create("k", Some("caller")).await.unwrap();
    let request = Request::builder()
        .method("POST")
        .uri("http://localhost/v1/chat/completions")
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .header("x-conversation-key", "client-c")
        .body(Body::from(
            json!({"model":"chat","stream":true,"messages":[{"role":"user","content":"hi"}]})
                .to_string(),
        ))
        .unwrap();
    let (status, _, body) = send(&h, request).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("model temporarily unavailable"), "{body}");
    assert!(
        !body.contains("main") && !body.contains("openrouter"),
        "{body}"
    );
}

const GROQ_HEADERS: &[(&str, &str)] = &[
    ("x-ratelimit-limit-requests", "1000"),
    ("x-ratelimit-remaining-requests", "750"),
    ("x-ratelimit-reset-requests", "2m0s"),
    ("x-ratelimit-limit-tokens", "6000"),
    ("x-ratelimit-remaining-tokens", "5900"),
    ("x-ratelimit-reset-tokens", "1s"),
];

async fn connections(h: &Harness) -> Value {
    let (status, _, body) = send(
        h,
        Request::builder()
            .uri("http://localhost/admin/connections")
            .header("x-kotoyose-admin", "1")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).unwrap()
}

fn row<'a>(rows: &'a Value, id: &str) -> &'a Value {
    rows["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap()
}

#[tokio::test]
async fn response_headers_land_in_the_key_state_without_adding_events() {
    let reference = harness(|_, _| Reply::Ok("hi"), vec![]).await;
    let (_, _, plain) = send(&reference, turn("chat")).await;
    let h = harness(|_, _| Reply::OkWith("hi", GROQ_HEADERS), vec![]).await;
    let (status, _, body) = send(&h, turn("chat")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // 残量はイベント列にも client の出力にも出ない。
    assert_eq!(
        body.matches("data:").count(),
        plain.matches("data:").count()
    );
    assert!(
        !body.contains("ratelimit") && !leaks_header_value(&body, "750"),
        "{body}"
    );
    let usage = h.state.key_usage.read().await;
    let main = &usage["router#main"];
    assert_eq!(main.source.as_deref(), Some("headers"));
    assert!(main.updated_at.is_some());
    assert_eq!(main.windows["requests"].remaining, Some(750.0));
    assert_eq!(main.windows["requests"].limit, Some(1000.0));
    assert_eq!(main.windows["tokens"].remaining, Some(5900.0));
    // 実行しなかったキーには行を作らない。
    assert!(!usage.contains_key("router#sub"));
    // 記録の metadata にも残量は入らない。
    let detail = h
        .state
        .sessions
        .get_session_detail("c1", None, None, Some("admin"))
        .await
        .unwrap()
        .unwrap();
    assert!(!leaks_header_value(
        &detail.interactions[0].metadata.to_string(),
        "750"
    ));
}

/// ヘッダー由来の値が JSON の値として出ているかを見る。
/// `created` の unix 時刻や id の UUID に同じ数字列が偶然含まれても誤検知しないよう、
/// 単純な部分一致ではなく値の区切りと合わせて判定する。
fn leaks_header_value(text: &str, value: &str) -> bool {
    [
        format!(":{value}"),
        format!(": {value}"),
        format!("\"{value}\""),
        format!("{value}.0"),
    ]
    .iter()
    .any(|needle| text.contains(needle.as_str()))
}

#[tokio::test]
async fn a_429_with_headers_records_the_window_and_still_switches_keys() {
    let h = harness(
        |key, _| {
            if key == "sk-main" {
                Reply::StatusWith(
                    429,
                    &[
                        ("x-ratelimit-limit", "20"),
                        ("x-ratelimit-remaining", "0"),
                        ("x-ratelimit-reset", "4102444800000"),
                    ],
                )
            } else {
                Reply::Ok("hi")
            }
        },
        vec![],
    )
    .await;
    let (status, _, body) = send(&h, turn("chat")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(h.keys_called(), ["sk-main", "sk-sub"]);
    let usage = h.state.key_usage.read().await;
    let window = &usage["router#main"].windows["requests"];
    assert_eq!((window.remaining, window.limit), (Some(0.0), Some(20.0)));
    assert!(window.resets_at.is_some());
}

#[tokio::test]
async fn a_single_key_connection_records_its_windows_under_the_default_key() {
    let h = harness(|_, _| Reply::OkWith("hi", GROQ_HEADERS), vec![]).await;
    let (status, _, body) = send(&h, turn("single")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let usage = h.state.key_usage.read().await;
    assert_eq!(
        usage["solo#default"].windows["requests"].remaining,
        Some(750.0)
    );
    assert_eq!(usage.len(), 1);
}

#[tokio::test]
async fn the_connection_response_has_a_keys_table_and_the_next_keys_quota() {
    let h = harness(
        |key, _| {
            if key == "sk-main" {
                Reply::StatusWith(402, &[])
            } else {
                Reply::OkWith("hi", GROQ_HEADERS)
            }
        },
        vec![],
    )
    .await;
    h.state
        .config
        .write()
        .await
        .connections
        .get_mut("router")
        .unwrap()
        .show_quota = true;
    let _ = send(&h, turn("chat")).await;
    let rows = connections(&h).await;
    let router = row(&rows, "router");
    let keys = router["keys"].as_array().unwrap();
    let names: Vec<_> = keys.iter().map(|k| k["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["main", "sub", "ci", "ghost"]);
    // main は 402 でキー全体が休み、sub は成功して窓を持つ。
    assert_eq!(keys[0]["cooldowns"][0]["model"], "*");
    assert!(keys[0]["cooldowns"][0]["until"].is_string());
    assert_eq!(keys[1]["status"], "ok");
    assert_eq!(keys[1]["source"], "headers");
    assert!(keys[1]["updated_at"].is_string());
    let window = keys[1]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["name"] == "requests")
        .unwrap();
    assert_eq!(window["remaining"], 750.0);
    assert_eq!(window["limit"], 1000.0);
    assert_eq!(window["source"], "headers");
    // 残量は、次に使われるキー (main は休み中なので sub) の窓の変換。
    let quota = router["state"]["quota"].as_array().unwrap();
    let names: Vec<_> = quota
        .iter()
        .map(|w| w["window"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["requests", "tokens"]);
    assert_eq!(quota[0]["used_percent"], 25.0);
    // 残量を出さない接続 (show_quota: false) には変換しない。keys の表は出る。
    let solo = row(&rows, "solo");
    assert_eq!(solo["keys"][0]["name"], "default");
    assert!(solo["state"]["quota"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn the_record_names_the_key_only_for_multi_key_connections() {
    let h = harness(rate_limits(Reply::Status(429, None)), vec![]).await;
    let _ = send(&h, turn("chat")).await;
    let detail = h
        .state
        .sessions
        .get_session_detail("c1", None, None, Some("admin"))
        .await
        .unwrap()
        .unwrap();
    let metadata = &detail.interactions.last().unwrap().metadata;
    assert_eq!(metadata[kotoyose_storage::meta::KEY_NAME], "sub");
    let single = harness(|_, _| Reply::Ok("hi"), vec![]).await;
    let _ = send(&single, turn("single")).await;
    let detail = single
        .state
        .sessions
        .get_session_detail("c1", None, None, Some("admin"))
        .await
        .unwrap()
        .unwrap();
    assert!(
        detail
            .interactions
            .last()
            .unwrap()
            .metadata
            .get(kotoyose_storage::meta::KEY_NAME)
            .is_none()
    );
}
