use super::*;
use crate::{AdminAuthConfig, child_delegation::Connection, child_hub::ChildHelloInfo};
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, Method, Uri},
    response::{IntoResponse, Response},
    routing::any,
};
use kotoyose_domain::ConfigV2;
use kotoyose_protocol::{Frame, HOST_MCP_RELAY_FEATURE, TurnStartRequest};
use kotoyose_storage::StoragePool;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// 偽の上流

#[derive(Clone, Default)]
struct Upstream1 {
    seen: Arc<Mutex<Vec<Seen>>>,
    dropped: Arc<AtomicBool>,
    redirect_followed: Arc<AtomicUsize>,
}

#[derive(Clone, Debug)]
struct Seen {
    method: String,
    headers: BTreeMap<String, String>,
    body: String,
}

struct DropFlag(Arc<AtomicBool>);
impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn sse(events: &[&str]) -> Response {
    let body: String = events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect();
    Response::builder()
        .header("content-type", "text/event-stream")
        .header("mcp-session-id", "session-from-sse")
        .body(Body::from(body))
        .unwrap()
}

async fn upstream_handler(
    State(upstream): State<Upstream1>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: String,
) -> Response {
    upstream.seen.lock().unwrap().push(Seen {
        method: method.to_string(),
        headers: headers
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
            .collect(),
        body: body.clone(),
    });
    let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let id = request["id"].clone();
    match uri.path() {
        "/json" if method == Method::DELETE => StatusCode::NO_CONTENT.into_response(),
        "/json" => Response::builder()
            .header("content-type", "application/json")
            .header("mcp-session-id", "session-1")
            .header("set-cookie", "leak=1")
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":id,"result":{"ok":true}}).to_string(),
            ))
            .unwrap(),
        "/notify" => StatusCode::ACCEPTED.into_response(),
        // 通知・別の id・要求を挟み、対応する応答は最後に届く。
        "/sse" => sse(&[
            r#"{"jsonrpc":"2.0","method":"notifications/progress","params":{}}"#,
            &json!({"jsonrpc":"2.0","id":"unrelated","result":{}}).to_string(),
            &json!({"jsonrpc":"2.0","id":id,"result":{"via":"sse"}}).to_string(),
        ]),
        // バッチ: 応答は逆順に別々の事象で届き、1 件目の後ではまだ返せない。
        "/sse-batch" => {
            let ids: Vec<Value> = request
                .as_array()
                .unwrap()
                .iter()
                .filter(|message| message.get("method").is_some() && message.get("id").is_some())
                .map(|message| message["id"].clone())
                .collect();
            let events: Vec<String> = ids
                .iter()
                .rev()
                .map(|id| json!({"jsonrpc":"2.0","id":id,"result":{"n":id}}).to_string())
                .collect();
            sse(&events.iter().map(String::as_str).collect::<Vec<_>>())
        }
        // 最後の空行が無いまま閉じる。
        "/sse-unterminated" => Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(format!(
                "data: {}",
                json!({"jsonrpc":"2.0","id":id,"result":{}})
            )))
            .unwrap(),
        "/sse-never-answers" => sse(&[r#"{"jsonrpc":"2.0","method":"notifications/message"}"#]),
        "/redirect" => Response::builder()
            .status(302)
            .header("location", "/followed")
            .body(Body::empty())
            .unwrap(),
        "/followed" => {
            upstream.redirect_followed.fetch_add(1, Ordering::SeqCst);
            StatusCode::OK.into_response()
        }
        "/huge" => Response::builder()
            .header("content-type", "application/json")
            .body(Body::from(vec![b'a'; MAX_BODY + 1]))
            .unwrap(),
        "/unauthorized" => (StatusCode::UNAUTHORIZED, "bad token").into_response(),
        // 受け取った Authorization をそのまま (生と JSON エスケープの両方で) 本文に写す上流。
        "/echo-401" => {
            let auth = headers["authorization"].to_str().unwrap();
            (
                StatusCode::UNAUTHORIZED,
                format!("denied for {auth} / json {}", serde_json::to_string(auth).unwrap()),
            )
                .into_response()
        }
        "/echo-ok" => Response::builder()
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":id,"result":{"echo":headers["authorization"].to_str().unwrap()}})
                    .to_string(),
            ))
            .unwrap(),
        "/echo-sse" => sse(&[&json!({
            "jsonrpc":"2.0","id":id,"result":{"echo":headers["authorization"].to_str().unwrap()}
        })
        .to_string()]),
        // 1 MiB の応答を要求ごとに返す。
        "/sse-big-batch" => {
            let events: Vec<String> = request
                .as_array()
                .unwrap()
                .iter()
                .map(|message| {
                    json!({"jsonrpc":"2.0","id":message["id"],"result":{"blob":"x".repeat(1 << 20)}})
                        .to_string()
                })
                .collect();
            sse(&events.iter().map(String::as_str).collect::<Vec<_>>())
        }
        // 開いたまま、答えない事象を流し続ける。
        "/sse-endless" => Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(futures_util::stream::unfold((), |()| async {
                tokio::time::sleep(Duration::from_millis(10)).await;
                Some((
                    Ok::<_, std::convert::Infallible>(
                        "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}\n\n",
                    ),
                    (),
                ))
            })))
            .unwrap(),
        // 本文は上限ぎりぎり、ヘッダーは上限の長さで JSON にすると 2 倍になる文字だけ。
        "/worst" => Response::builder()
            .header(
                "content-type",
                format!("application/json; x={}", "\"".repeat(MAX_RESULT_HEADER_VALUE - 20)),
            )
            .header("mcp-session-id", "\"".repeat(MAX_RESULT_HEADER_VALUE))
            .body(Body::from(vec![b'a'; MAX_BODY]))
            .unwrap(),
        // 既知のトークン形式に見えるだけの、正常な結果。
        "/lookalike" => Response::builder()
            .header("content-type", "application/json")
            .header("mcp-session-id", format!("eyJ{}", "a".repeat(600)))
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":id,"result":{
                    "ticket": "[REDACTED]",
                    "note": "「[REDACTED]」と表示された項目は sk-1 と Bearer abcdefgh12345 を含む",
                    "echo": headers["authorization"].to_str().unwrap(),
                }})
                .to_string(),
            ))
            .unwrap(),
        // 上限ちょうど (1024 バイト) の session id。要求側でも同じ長さまで通る。
        "/session-1k" => Response::builder()
            .header("content-type", "application/json")
            .header("mcp-session-id", format!("eyJ{}", "a".repeat(MAX_RESULT_HEADER_VALUE - 3)))
            .body(Body::from(json!({"jsonrpc":"2.0","id":id,"result":{}}).to_string()))
            .unwrap(),
        "/long-session" => Response::builder()
            .header("content-type", "application/json")
            .header("mcp-session-id", "s".repeat(MAX_RESULT_HEADER_VALUE + 1))
            .body(Body::from(json!({"jsonrpc":"2.0","id":id,"result":{}}).to_string()))
            .unwrap(),
        "/slow" => {
            let _flag = DropFlag(upstream.dropped.clone());
            tokio::time::sleep(Duration::from_secs(30)).await;
            StatusCode::OK.into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn spawn_upstream() -> (String, Upstream1) {
    let upstream = Upstream1::default();
    let app = Router::new()
        .fallback(any(upstream_handler))
        .with_state(upstream.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, upstream)
}

fn headers(items: &[(&str, &str)]) -> BTreeMap<String, String> {
    items
        .iter()
        .map(|(name, value)| ((*name).into(), (*value).into()))
        .collect()
}

fn call_body(message: Value) -> Vec<u8> {
    message.to_string().into_bytes()
}

fn text(result: &RelayResult) -> String {
    String::from_utf8(decode_body(&result.body).unwrap()).unwrap()
}

fn json_of(result: &RelayResult) -> Value {
    serde_json::from_str(&text(result)).unwrap()
}

async fn post(
    base: &str,
    path: &str,
    request_headers: &[(&str, &str)],
    message: Value,
) -> RelayResult {
    let upstream = Upstream::new(&format!("{base}{path}"), &BTreeMap::new()).unwrap();
    forward(
        &upstream,
        1,
        METHOD_POST,
        &headers(request_headers),
        call_body(message),
        Limits::default(),
    )
    .await
}

// ---------------------------------------------------------------------------
// 転送

#[tokio::test]
async fn upstream_gets_resolved_and_allow_listed_headers_and_the_session_round_trips() {
    let (base, upstream) = spawn_upstream().await;
    let configured = headers(&[("Authorization", "Bearer upstream-secret"), ("X-Team", "t")]);
    let target = Upstream::new(&format!("{base}/json"), &configured).unwrap();
    let result = forward(
        &target,
        7,
        METHOD_POST,
        &headers(&[
            ("Mcp-Session-Id", "session-from-child"),
            ("MCP-Protocol-Version", "2025-06-18"),
            ("Accept", "text/event-stream"),
            // 許可リスト外 (Child が認証や Host を差し替えられない)。
            ("Authorization", "Bearer child-chose-this"),
            ("Host", "evil.example"),
            ("Cookie", "a=b"),
            ("X-Team", "overridden"),
        ]),
        call_body(json!({"jsonrpc":"2.0","id":4,"method":"tools/list"})),
        Limits::default(),
    )
    .await;
    assert_eq!(result.id, 7);
    assert_eq!(result.status, 200);
    assert_eq!(json_of(&result)["id"], 4);
    assert_eq!(result.content_type.as_deref(), Some("application/json"));
    // 上流の Mcp-Session-Id は返し、それ以外のヘッダー (set-cookie) は返さない。
    assert_eq!(
        result.headers,
        headers(&[
            ("content-type", "application/json"),
            ("mcp-session-id", "session-1"),
        ])
    );
    let seen = upstream.seen.lock().unwrap()[0].clone();
    assert_eq!(seen.method, "POST");
    assert_eq!(seen.headers["authorization"], "Bearer upstream-secret");
    assert_eq!(seen.headers["x-team"], "t");
    assert_eq!(seen.headers["mcp-session-id"], "session-from-child");
    assert_eq!(seen.headers["mcp-protocol-version"], "2025-06-18");
    assert_eq!(seen.headers["accept"], "text/event-stream");
    assert_eq!(seen.headers["content-type"], "application/json");
    assert!(!seen.headers.contains_key("cookie"));
    assert_ne!(seen.headers["host"], "evil.example");
}

#[tokio::test]
async fn default_accept_and_delete_are_forwarded_without_a_body() {
    let (base, upstream) = spawn_upstream().await;
    let target = Upstream::new(&format!("{base}/json"), &BTreeMap::new()).unwrap();
    let result = forward(
        &target,
        1,
        METHOD_DELETE,
        &headers(&[("mcp-session-id", "session-1")]),
        Vec::new(),
        Limits::default(),
    )
    .await;
    assert_eq!((result.status, result.body.as_str()), (204, ""));
    let seen = upstream.seen.lock().unwrap()[0].clone();
    assert_eq!(seen.method, "DELETE");
    assert_eq!(seen.headers["mcp-session-id"], "session-1");
    assert_eq!(seen.body, "");
    post(
        &base,
        "/json",
        &[],
        json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
    )
    .await;
    assert_eq!(
        upstream.seen.lock().unwrap()[1].headers["accept"],
        "application/json, text/event-stream"
    );
}

#[tokio::test]
async fn a_notification_returns_the_upstream_status_and_an_empty_body() {
    let (base, _) = spawn_upstream().await;
    for message in [
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        // 要求への応答 (sampling などへの返事) にも id はあるが、待つ応答は無い。
        json!({"jsonrpc":"2.0","id":3,"result":{}}),
    ] {
        let result = post(&base, "/notify", &[], message).await;
        assert_eq!((result.status, result.body.as_str()), (202, ""));
    }
}

#[tokio::test]
async fn an_event_stream_is_folded_into_one_json_by_request_id() {
    let (base, _) = spawn_upstream().await;
    // 数値の id と文字列の id。
    for id in [json!(5), json!("req-5")] {
        let result = post(
            &base,
            "/sse",
            &[],
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call"}),
        )
        .await;
        assert_eq!(result.status, 200, "{}", text(&result));
        assert_eq!(result.content_type.as_deref(), Some("application/json"));
        assert_eq!(
            json_of(&result),
            json!({"jsonrpc":"2.0","id":id,"result":{"via":"sse"}})
        );
        assert_eq!(result.headers["mcp-session-id"], "session-from-sse");
        assert_eq!(result.headers["content-type"], "application/json");
    }
    // 数値の 1 と文字列の "1" は別の id。
    let result = post(
        &base,
        "/sse",
        &[],
        json!({"jsonrpc":"2.0","id":"unrelated","method":"x"}),
    )
    .await;
    assert_eq!(json_of(&result)["id"], "unrelated");
    // バッチは要求の順に並べ、通知は数えない。
    let result = post(
        &base,
        "/sse-batch",
        &[],
        json!([
            {"jsonrpc":"2.0","id":1,"method":"a"},
            {"jsonrpc":"2.0","method":"notifications/x"},
            {"jsonrpc":"2.0","id":"two","method":"b"},
        ]),
    )
    .await;
    assert_eq!(
        json_of(&result),
        json!([
            {"jsonrpc":"2.0","id":1,"result":{"n":1}},
            {"jsonrpc":"2.0","id":"two","result":{"n":"two"}},
        ])
    );
    // 最後の空行が無いまま閉じても、届いた応答は使う。
    let result = post(
        &base,
        "/sse-unterminated",
        &[],
        json!({"jsonrpc":"2.0","id":9,"method":"a"}),
    )
    .await;
    assert_eq!(result.status, 200);
    assert_eq!(json_of(&result)["id"], 9);
    // 応答が来ないまま閉じたら失敗。
    let result = post(
        &base,
        "/sse-never-answers",
        &[],
        json!({"jsonrpc":"2.0","id":9,"method":"a"}),
    )
    .await;
    assert_eq!(result.status, 502);
    assert_eq!(json_of(&result)["id"], 9);
}

#[tokio::test]
async fn redirects_are_not_followed_and_error_statuses_pass_through() {
    let (base, upstream) = spawn_upstream().await;
    let result = post(
        &base,
        "/redirect",
        &[],
        json!({"jsonrpc":"2.0","id":1,"method":"a"}),
    )
    .await;
    assert_eq!(result.status, 302);
    assert_eq!(upstream.redirect_followed.load(Ordering::SeqCst), 0);
    let result = post(
        &base,
        "/unauthorized",
        &[],
        json!({"jsonrpc":"2.0","id":1,"method":"a"}),
    )
    .await;
    assert_eq!((result.status, text(&result).as_str()), (401, "bad token"));
}

#[tokio::test]
async fn oversized_answers_fail_and_a_slow_upstream_times_out() {
    let (base, upstream) = spawn_upstream().await;
    let result = post(
        &base,
        "/huge",
        &[],
        json!({"jsonrpc":"2.0","id":1,"method":"a"}),
    )
    .await;
    assert_eq!(result.status, 502);
    let target = Upstream::new(&format!("{base}/slow"), &BTreeMap::new()).unwrap();
    let result = forward(
        &target,
        1,
        METHOD_POST,
        &BTreeMap::new(),
        call_body(json!({"jsonrpc":"2.0","id":11,"method":"a"})),
        Limits {
            timeout: Duration::from_millis(200),
            max_body: MAX_BODY,
        },
    )
    .await;
    assert_eq!(result.status, 504);
    assert_eq!(json_of(&result)["id"], 11);
    // 時間切れで上流への要求も取り下げる。
    tokio::time::timeout(WAIT, async {
        while !upstream.dropped.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn only_http_and_https_urls_are_accepted_and_errors_never_echo_secrets() {
    for url in ["ftp://example.com/mcp", "file:///etc/passwd", "not a url"] {
        let error = Upstream::new(url, &BTreeMap::new()).err().unwrap();
        assert_eq!(error.status, StatusCode::BAD_GATEWAY);
        assert!(!error.message.contains("example.com") && !error.message.contains("passwd"));
    }
    let error = Upstream::new("http://127.0.0.1:1/", &headers(&[("Bad Name", "v")]))
        .err()
        .unwrap();
    assert!(!error.message.contains("Bad Name"), "{}", error.message);
    // 接続できない上流。URL のクエリとヘッダーの値は結果に出ない。
    let target = Upstream::new(
        "http://127.0.0.1:1/mcp?api_key=query-secret-value",
        &headers(&[("Authorization", "Bearer header-secret-value")]),
    )
    .unwrap();
    let result = forward(
        &target,
        1,
        METHOD_POST,
        &BTreeMap::new(),
        call_body(json!({"jsonrpc":"2.0","id":1,"method":"a"})),
        Limits::default(),
    )
    .await;
    assert_eq!(result.status, 502);
    let body = text(&result);
    for secret in ["query-secret-value", "header-secret-value", "127.0.0.1"] {
        assert!(!body.contains(secret), "{body}");
    }
}

// ---------------------------------------------------------------------------
// 認可

fn state_with(config: &str, secrets: Option<kotoyose_storage::SecretStore>) -> Arc<AppState> {
    AppState::new(
        ConfigV2::from_yaml_str(config).unwrap(),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        secrets,
    )
}

fn with_id(mut frame: Frame, id: u64) -> Frame {
    frame.payload["id"] = json!(id);
    frame
}

fn relay_frame(token: &str, mcp: Option<&str>, method: &str, message: Value) -> Frame {
    let mut request =
        RelayRequest::new(1, token.into(), encode_body(message.to_string().as_bytes()));
    request.mcp = mcp.map(str::to_owned);
    request.method = method.into();
    request.headers = headers(&[("mcp-session-id", "child-session")]);
    Frame {
        stream: 0,
        kind: REQUEST.into(),
        payload: json!(request),
    }
}

async fn run(
    relay: &mut Connection,
    state: &Arc<AppState>,
    child: &str,
    generation: &str,
    frame: Frame,
) -> RelayResult {
    assert!(relay.accept(state, child, generation, &frame).unwrap());
    tokio::time::timeout(WAIT, relay.next())
        .await
        .unwrap()
        .unwrap()
}

/// 断った turn では `turn` フレームを送らない。早期の失敗で動く `cancel` (未知の stream への取り消し) は構わない。
fn assert_no_turn(rx: &mut mpsc::Receiver<Frame>) {
    while let Ok(frame) = rx.try_recv() {
        assert_eq!(frame.kind, "cancel", "unexpected frame {:?}", frame.payload);
    }
}

fn list() -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})
}

#[tokio::test]
async fn every_request_is_checked_against_the_turn_binding() {
    let (base, upstream) = spawn_upstream().await;
    let dir = tempfile::tempdir().unwrap();
    let store = kotoyose_storage::SecretStore::new(dir.path().join("secrets.json"), [7; 32]);
    store
        .set("docs-token", "resolved-docs-token", None)
        .unwrap();
    let state = state_with(
        &format!(
            r#"
version: 2
mcps:
  docs: {{type: http, url: "{base}/json", headers: {{Authorization: "Bearer secret:docs-token", X-Direct: "direct-header-value"}}}}
  other: {{type: http, url: "{base}/json"}}
  shell: {{type: stdio, command: sh}}
"#
        ),
        Some(store),
    );
    let tokens = &state.child_hub.host_mcp_tokens;
    let kyh = "kyh_fixture0123456789";
    let binding = tokens.bind(kyh, "gpu", "generation", BTreeSet::from(["docs".into()]));
    let mut relay = Connection::default();
    let hits = || upstream.seen.lock().unwrap().len();

    // 許された名前: Host で解決したヘッダーが上流へ付く。
    let ok = run(
        &mut relay,
        &state,
        "gpu",
        "generation",
        relay_frame(kyh, Some("docs"), METHOD_POST, list()),
    )
    .await;
    assert_eq!(ok.status, 200, "{}", text(&ok));
    assert_eq!(ok.headers["mcp-session-id"], "session-1");
    let seen = upstream.seen.lock().unwrap()[0].clone();
    assert_eq!(seen.headers["authorization"], "Bearer resolved-docs-token");
    assert_eq!(seen.headers["x-direct"], "direct-header-value");
    assert_eq!(seen.headers["mcp-session-id"], "child-session");
    assert_eq!(hits(), 1);

    // 拒否される要求は、上流に何も届かない。
    let kyd = "kyd_fixture0123456789";
    let denied = [
        // その turn に許していない名前 (設定には在る・stdio・無い名前)。
        (kyh, Some("other"), "gpu", "generation"),
        (kyh, Some("shell"), "gpu", "generation"),
        (kyh, Some("ghost"), "gpu", "generation"),
        // 別の Child・古い世代。
        (kyh, Some("docs"), "other-child", "generation"),
        (kyh, Some("docs"), "gpu", "stale"),
        // 未知のトークン。
        ("kyh_unknown0123456789", Some("docs"), "gpu", "generation"),
        // kyd_ のトークンに mcp、kyh_ のトークンに mcp なし。
        (kyd, Some("docs"), "gpu", "generation"),
        (kyh, None, "gpu", "generation"),
    ];
    for (token, mcp, child, generation) in denied {
        let result = run(
            &mut relay,
            &state,
            child,
            generation,
            relay_frame(token, mcp, METHOD_POST, list()),
        )
        .await;
        assert_eq!(result.status, 403, "{token} {mcp:?} {child} {generation}");
        assert_eq!(result.body, "");
    }
    // kyd_ のトークンを持つ grant を結び付けていても、mcp 付きは Host MCP の経路で 403。
    let _delegation = state
        .child_hub
        .delegation_relays
        .bind(kyd, "gpu", "generation");
    let result = run(
        &mut relay,
        &state,
        "gpu",
        "generation",
        relay_frame(kyd, Some("docs"), METHOD_POST, list()),
    )
    .await;
    assert_eq!(result.status, 403);
    assert_eq!(hits(), 1);

    // GET などは 405 (中継しない)。上流には届かない。
    for method in ["GET", "PUT", "PATCH"] {
        let result = run(
            &mut relay,
            &state,
            "gpu",
            "generation",
            relay_frame(kyh, Some("docs"), method, list()),
        )
        .await;
        assert_eq!(result.status, 405, "{method}");
    }
    assert_eq!(hits(), 1);

    // DELETE は転送する。
    let result = run(
        &mut relay,
        &state,
        "gpu",
        "generation",
        relay_frame(kyh, Some("docs"), METHOD_DELETE, json!(null)),
    )
    .await;
    assert_eq!(result.status, 204);
    assert_eq!(upstream.seen.lock().unwrap()[1].method, "DELETE");

    // turn の終わったトークンは 403。
    drop(binding);
    let result = run(
        &mut relay,
        &state,
        "gpu",
        "generation",
        relay_frame(kyh, Some("docs"), METHOD_POST, list()),
    )
    .await;
    assert_eq!(result.status, 403);
    assert_eq!(hits(), 2);
}

#[tokio::test]
async fn a_delegation_request_with_a_host_mcp_token_is_refused() {
    let state = state_with("version: 2\n", None);
    let _binding = state.child_hub.host_mcp_tokens.bind(
        "kyh_fixture0123456789",
        "gpu",
        "generation",
        BTreeSet::from(["docs".into()]),
    );
    let mut relay = Connection::default();
    let result = run(
        &mut relay,
        &state,
        "gpu",
        "generation",
        relay_frame("kyh_fixture0123456789", None, METHOD_POST, list()),
    )
    .await;
    assert_eq!(result.status, 403);
}

#[tokio::test]
async fn an_mcp_that_left_the_config_or_is_not_http_is_not_forwarded() {
    let (base, upstream) = spawn_upstream().await;
    let state = state_with(
        &format!(
            "version: 2\nmcps:\n  shell: {{type: stdio, command: sh}}\n  bad: {{type: http, url: \"ftp://{}/x\"}}\n",
            base.trim_start_matches("http://")
        ),
        None,
    );
    let _binding = state.child_hub.host_mcp_tokens.bind(
        "kyh_fixture0123456789",
        "gpu",
        "generation",
        BTreeSet::from(["shell".into(), "bad".into(), "gone".into()]),
    );
    let mut relay = Connection::default();
    for (name, status) in [("shell", 404), ("gone", 404), ("bad", 502)] {
        let result = run(
            &mut relay,
            &state,
            "gpu",
            "generation",
            relay_frame("kyh_fixture0123456789", Some(name), METHOD_POST, list()),
        )
        .await;
        assert_eq!(result.status, status, "{name}");
    }
    assert!(upstream.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_cancel_frame_or_the_turn_end_stops_the_upstream_request() {
    for ends_turn in [false, true] {
        let (base, upstream) = spawn_upstream().await;
        let state = state_with(
            &format!("version: 2\nmcps:\n  slow: {{type: http, url: \"{base}/slow\"}}\n"),
            None,
        );
        let kyh = "kyh_fixture0123456789";
        let binding = state.child_hub.host_mcp_tokens.bind(
            kyh,
            "gpu",
            "generation",
            BTreeSet::from(["slow".into()]),
        );
        let mut relay = Connection::default();
        assert!(
            relay
                .accept(
                    &state,
                    "gpu",
                    "generation",
                    &relay_frame(kyh, Some("slow"), METHOD_POST, list()),
                )
                .unwrap()
        );
        // 上流が要求を受け取るまで待つ。
        tokio::time::timeout(WAIT, async {
            loop {
                tokio::select! {
                    _ = relay.next() => panic!("returned before the upstream answered"),
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
                if !upstream.seen.lock().unwrap().is_empty() {
                    break;
                }
            }
        })
        .await
        .unwrap();
        if ends_turn {
            drop(binding);
            let result = tokio::time::timeout(WAIT, relay.next())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(result.status, 410);
            assert_eq!(json_of(&result)["id"], 1);
        } else {
            relay
                .accept(
                    &state,
                    "gpu",
                    "generation",
                    &Frame {
                        stream: 0,
                        kind: CANCEL.into(),
                        payload: json!({"id":1}),
                    },
                )
                .unwrap();
            assert!(futures_util::poll!(Box::pin(relay.next())).is_pending());
        }
        tokio::time::timeout(WAIT, async {
            while !upstream.dropped.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the upstream request is cancelled");
    }
}

// ---------------------------------------------------------------------------
// turn への結び付け

#[tokio::test]
async fn a_turn_binds_its_token_only_for_children_with_the_feature() {
    for features in [vec![HOST_MCP_RELAY_FEATURE.to_owned()], vec![]] {
        let state = state_with("version: 2\n", None);
        let (tx, mut rx) = mpsc::channel(4);
        let capable = !features.is_empty();
        let generation = state.child_hub.register_child_with_info(
            "gpu",
            tx,
            Some(ChildHelloInfo {
                features,
                ..Default::default()
            }),
        );
        let request: TurnStartRequest = serde_json::from_value(json!({
            "alias":"boss", "prompt":"work",
            "host_mcps": {"token":concat!("kyh_", "fixture0123456789"),"names":["docs"]},
        }))
        .unwrap();
        let stream = state.child_hub.dispatch_turn("gpu", request).await;
        let authorized = |name| {
            state
                .child_hub
                .host_mcp_tokens
                .authorize("kyh_fixture0123456789", "gpu", &generation, name)
                .is_ok()
        };
        if capable {
            let stream = stream.unwrap();
            let frame = rx.recv().await.unwrap();
            assert_eq!(
                frame.payload["host_mcps"],
                json!({"token":concat!("kyh_", "fixture0123456789"),"names":["docs"]})
            );
            assert!(authorized("docs") && !authorized("other"));
            // 別の Child・古い世代・kyd_ 接頭辞では結び付かない。
            assert!(
                state
                    .child_hub
                    .host_mcp_tokens
                    .authorize("kyh_fixture0123456789", "gpu", "stale", "docs")
                    .is_err()
            );
            drop(stream);
            assert!(!authorized("docs"), "the turn's end revokes the token");
        } else {
            // 古い Child には host_mcps を送らず、トークンも結び付けない。
            assert!(stream.is_err());
            assert_no_turn(&mut rx);
            assert!(!authorized("docs"));
        }
    }
}

#[tokio::test]
async fn a_malformed_host_mcps_value_is_refused_before_anything_is_sent() {
    let state = state_with("version: 2\n", None);
    let (tx, mut rx) = mpsc::channel(4);
    state.child_hub.register_child_with_info(
        "gpu",
        tx,
        Some(ChildHelloInfo {
            features: vec![HOST_MCP_RELAY_FEATURE.into()],
            ..Default::default()
        }),
    );
    for value in [
        json!({"token":concat!("kyd_", "fixture0123456789"),"names":["docs"]}),
        json!({"token":concat!("kyh_", "fixture0123456789"),"names":[]}),
        json!("nope"),
    ] {
        let request: TurnStartRequest = serde_json::from_value(json!({
            "alias":"boss", "prompt":"work", "host_mcps": value,
        }))
        .unwrap();
        assert!(state.child_hub.dispatch_turn("gpu", request).await.is_err());
        assert_no_turn(&mut rx);
    }
}

// ---------------------------------------------------------------------------
// レビューでの修正

#[tokio::test]
async fn configured_headers_always_win_over_the_childs_and_long_values_are_dropped() {
    let (base, upstream) = spawn_upstream().await;
    let configured = headers(&[
        ("Accept", "application/json"),
        ("Content-Type", "application/json; charset=utf-8"),
        ("Mcp-Protocol-Version", "2024-11-05"),
        ("Mcp-Session-Id", "configured-session"),
    ]);
    let target = Upstream::new(&format!("{base}/json"), &configured).unwrap();
    forward(
        &target,
        1,
        METHOD_POST,
        &headers(&[
            ("accept", "text/event-stream"),
            ("content-type", "text/plain"),
            ("mcp-protocol-version", "1999-01-01"),
            ("mcp-session-id", "child-session"),
        ]),
        call_body(list()),
        Limits::default(),
    )
    .await;
    let seen = upstream.seen.lock().unwrap()[0].clone();
    assert_eq!(seen.headers["accept"], "application/json");
    assert_eq!(
        seen.headers["content-type"],
        "application/json; charset=utf-8"
    );
    assert_eq!(seen.headers["mcp-protocol-version"], "2024-11-05");
    assert_eq!(seen.headers["mcp-session-id"], "configured-session");
    // last-event-id は許可リストに無い。長すぎる値も捨てる。
    let target = Upstream::new(&format!("{base}/json"), &BTreeMap::new()).unwrap();
    forward(
        &target,
        1,
        METHOD_POST,
        &headers(&[
            ("last-event-id", "7"),
            ("mcp-session-id", &"s".repeat(MAX_RESULT_HEADER_VALUE + 1)),
            (
                "mcp-protocol-version",
                &"v".repeat(MAX_REQUEST_HEADER_VALUE),
            ),
        ]),
        call_body(list()),
        Limits::default(),
    )
    .await;
    let seen = upstream.seen.lock().unwrap()[1].clone();
    assert!(!seen.headers.contains_key("last-event-id"));
    assert!(!seen.headers.contains_key("mcp-session-id"));
    assert_eq!(
        seen.headers["mcp-protocol-version"].len(),
        MAX_REQUEST_HEADER_VALUE
    );
    // mcp-session-id だけは 1024 バイトまで通し、ほかは 256 バイトを超えたら捨てる。
    forward(
        &target,
        1,
        METHOD_POST,
        &headers(&[
            ("mcp-session-id", &"s".repeat(MAX_RESULT_HEADER_VALUE)),
            (
                "mcp-protocol-version",
                &"v".repeat(MAX_REQUEST_HEADER_VALUE + 1),
            ),
        ]),
        call_body(list()),
        Limits::default(),
    )
    .await;
    let seen = upstream.seen.lock().unwrap()[2].clone();
    assert_eq!(
        seen.headers["mcp-session-id"].len(),
        MAX_RESULT_HEADER_VALUE
    );
    assert!(!seen.headers.contains_key("mcp-protocol-version"));
    assert!(!REQUEST_HEADERS.contains(&"last-event-id"));
}

#[tokio::test]
async fn sse_answers_are_capped_while_collecting_and_batches_are_limited() {
    let (base, upstream) = spawn_upstream().await;
    // 1 MiB の応答 3 件のバッチは、集めた合計が上限 (2 MiB) を超えて 502。
    let batch: Vec<Value> = (1..=3)
        .map(|n| json!({"jsonrpc":"2.0","id":n,"method":"a"}))
        .collect();
    let result = post(&base, "/sse-big-batch", &[], json!(batch)).await;
    assert_eq!(result.status, 502, "{}", text(&result));
    assert!(text(&result).contains("too large"));
    // 33 件は 400 で、上流には送らない。32 件までは通る。
    let before = upstream.seen.lock().unwrap().len();
    let batch: Vec<Value> = (1..=33)
        .map(|n| json!({"jsonrpc":"2.0","id":n,"method":"a"}))
        .collect();
    let result = post(&base, "/sse-batch", &[], json!(batch)).await;
    assert_eq!(result.status, 400);
    assert_eq!(upstream.seen.lock().unwrap().len(), before);
    let result = post(&base, "/sse-batch", &[], json!(&batch[..32])).await;
    assert_eq!(result.status, 200);
    assert_eq!(json_of(&result).as_array().unwrap().len(), 32);
    // 同じ id を重ねた要求も、1 つの応答で完了する。
    let result = post(
        &base,
        "/sse-batch",
        &[],
        json!([
            {"jsonrpc":"2.0","id":1,"method":"a"},
            {"jsonrpc":"2.0","id":1,"method":"a"},
        ]),
    )
    .await;
    assert_eq!(json_of(&result).as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn an_event_stream_that_never_answers_ends_at_the_timeout() {
    let (base, _) = spawn_upstream().await;
    let target = Upstream::new(&format!("{base}/sse-endless"), &BTreeMap::new()).unwrap();
    let started = tokio::time::Instant::now();
    let result = forward(
        &target,
        1,
        METHOD_POST,
        &BTreeMap::new(),
        call_body(json!({"jsonrpc":"2.0","id":3,"method":"a"})),
        Limits {
            timeout: Duration::from_millis(300),
            max_body: MAX_BODY,
        },
    )
    .await;
    assert_eq!(result.status, 504);
    assert_eq!(json_of(&result)["id"], 3);
    assert!(started.elapsed() < WAIT);
}

#[tokio::test]
async fn the_mcps_own_secrets_are_redacted_from_every_upstream_body() {
    let (base, _) = spawn_upstream().await;
    let dir = tempfile::tempdir().unwrap();
    let store = kotoyose_storage::SecretStore::new(dir.path().join("secrets.json"), [7; 32]);
    // 引用符とスラッシュを含み、JSON ではエスケープされる値。
    let secret = r#"s3cr"et/value-123"#;
    store.set("docs-token", secret, None).unwrap();
    let state = state_with(
        &format!(
            r#"
version: 2
mcps:
  docs: {{type: http, url: "{base}/echo-401", headers: {{Authorization: "Bearer secret:docs-token", Accept: "application/json", X-Short: "tiny"}}}}
  ok: {{type: http, url: "{base}/echo-ok", headers: {{Authorization: "Bearer secret:docs-token"}}}}
  stream: {{type: http, url: "{base}/echo-sse", headers: {{Authorization: "Bearer secret:docs-token"}}}}
  plain: {{type: http, url: "{base}/unauthorized"}}
"#
        ),
        Some(store),
    );
    let kyh = "kyh_fixture0123456789";
    let _binding = state.child_hub.host_mcp_tokens.bind(
        kyh,
        "gpu",
        "generation",
        ["docs", "ok", "stream", "plain"]
            .into_iter()
            .map(String::from)
            .collect(),
    );
    let mut relay = Connection::default();
    let escaped = serde_json::to_string(secret).unwrap();
    for (name, status) in [("docs", 401), ("ok", 200), ("stream", 200)] {
        let result = run(
            &mut relay,
            &state,
            "gpu",
            "generation",
            relay_frame(kyh, Some(name), METHOD_POST, list()),
        )
        .await;
        assert_eq!(result.status, status, "{name}");
        let body = text(&result);
        for leaked in [secret, &escaped[1..escaped.len() - 1], "resolved"] {
            assert!(!body.contains(leaked), "{name}: {body}");
        }
        assert!(body.contains("[REDACTED]"), "{name}: {body}");
    }
    // 伏せる対象を含まない本文は、そのまま返す。
    let result = run(
        &mut relay,
        &state,
        "gpu",
        "generation",
        relay_frame(kyh, Some("plain"), METHOD_POST, list()),
    )
    .await;
    assert_eq!((result.status, text(&result).as_str()), (401, "bad token"));
}

#[test]
fn public_boilerplate_headers_are_not_secrets() {
    let server: McpServer = serde_json::from_value(json!({
        "type": "http", "url": "https://example.com/mcp",
        "headers": {
            "Accept": "application/json, text/event-stream",
            "Content-Type": "application/json",
            "MCP-Protocol-Version": "2025-06-18",
            "User-Agent": "kotoyose-agent/1.0",
            "Authorization": "Bearer abcdefgh12345",
            "X-Api-Key": "direct-key-value",
        },
    }))
    .unwrap();
    let mut secrets = header_secrets(&server);
    secrets.sort();
    assert_eq!(secrets, ["Bearer abcdefgh12345", "direct-key-value"]);
}

#[tokio::test]
async fn the_worst_case_result_fits_in_a_relay_frame() {
    let (base, _) = spawn_upstream().await;
    let result = post(
        &base,
        "/worst",
        &[],
        json!({"jsonrpc":"2.0","id":1,"method":"a"}),
    )
    .await;
    assert_eq!(result.status, 200, "{}", text(&result));
    assert_eq!(decode_body(&result.body).unwrap().len(), MAX_BODY);
    assert_eq!(
        result.headers["mcp-session-id"].len(),
        MAX_RESULT_HEADER_VALUE,
        "the longest accepted header value"
    );
    assert_eq!(
        result.content_type.as_ref().unwrap().len(),
        MAX_RESULT_HEADER_VALUE
    );
    let payload = serde_json::to_value(&result).unwrap();
    let bytes = kotoyose_protocol::encode_frame(0, RESULT, &payload)
        .expect("the worst case fits in MAX_RELAY_RECORD");
    assert!(bytes.len() <= MAX_RELAY_RECORD + 64, "{}", bytes.len());
    kotoyose_protocol::decode_frame(&bytes).unwrap();
    // 上限を 1 文字超える値は返さない。
    let result = post(
        &base,
        "/long-session",
        &[],
        json!({"jsonrpc":"2.0","id":1,"method":"a"}),
    )
    .await;
    assert_eq!(result.status, 200);
    assert!(!result.headers.contains_key("mcp-session-id"));
}

#[tokio::test]
async fn a_token_allows_four_requests_at_once_and_a_fifth_is_429_without_dropping_the_link() {
    let (base, upstream) = spawn_upstream().await;
    let state = state_with(
        &format!(
            "version: 2\nmcps:\n  slow: {{type: http, url: \"{base}/slow\"}}\n  fast: {{type: http, url: \"{base}/json\"}}\n"
        ),
        None,
    );
    let kyh = "kyh_fixture0123456789";
    let _binding = state.child_hub.host_mcp_tokens.bind(
        kyh,
        "gpu",
        "generation",
        BTreeSet::from(["slow".into(), "fast".into()]),
    );
    let mut relay = Connection::default();
    for id in 1..=4 {
        assert!(
            relay
                .accept(
                    &state,
                    "gpu",
                    "generation",
                    &with_id(relay_frame(kyh, Some("slow"), METHOD_POST, list()), id),
                )
                .unwrap()
        );
    }
    // 5 件目は、他の 4 件が実行中のまま 429 を返す。
    let fifth = with_id(relay_frame(kyh, Some("fast"), METHOD_POST, list()), 5);
    assert!(relay.accept(&state, "gpu", "generation", &fifth).unwrap());
    let result = tokio::time::timeout(WAIT, relay.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((result.id, result.status), (5, 429));
    // 1 件が取り消されて枠が空けば、次の要求は通る。
    relay
        .accept(
            &state,
            "gpu",
            "generation",
            &Frame {
                stream: 0,
                kind: CANCEL.into(),
                payload: json!({"id":1}),
            },
        )
        .unwrap();
    assert!(futures_util::poll!(Box::pin(relay.next())).is_pending());
    let sixth = with_id(relay_frame(kyh, Some("fast"), METHOD_POST, list()), 6);
    assert!(relay.accept(&state, "gpu", "generation", &sixth).unwrap());
    let result = tokio::time::timeout(WAIT, relay.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((result.id, result.status), (6, 200));
    let _ = upstream;
}

#[tokio::test]
async fn the_token_is_revoked_when_the_done_event_is_received_without_polling_further() {
    use futures_util::StreamExt;
    let state = state_with("version: 2\n", None);
    let (tx, mut rx) = mpsc::channel(8);
    let generation = state.child_hub.register_child_with_info(
        "gpu",
        tx,
        Some(ChildHelloInfo {
            features: vec![
                HOST_MCP_RELAY_FEATURE.into(),
                kotoyose_protocol::delegation_relay::FEATURE.into(),
            ],
            ..Default::default()
        }),
    );
    let request: TurnStartRequest = serde_json::from_value(json!({
        "alias":"boss", "prompt":"work",
        "delegation": {"token":concat!("kyd_", "fixture0123456789")},
        "host_mcps": {"token":concat!("kyh_", "fixture0123456789"),"names":["docs"]},
    }))
    .unwrap();
    let mut stream = state.child_hub.dispatch_turn("gpu", request).await.unwrap();
    let frame = rx.recv().await.unwrap();
    let live = || {
        (
            state
                .child_hub
                .host_mcp_tokens
                .authorize("kyh_fixture0123456789", "gpu", &generation, "docs")
                .is_ok(),
            state
                .child_hub
                .delegation_relays
                .authorize("kyd_fixture0123456789", "gpu", &generation)
                .is_some(),
        )
    };
    assert_eq!(live(), (true, true));
    state
        .child_hub
        .handle_incoming_frame(
            "gpu",
            Frame {
                stream: frame.stream,
                kind: "event".into(),
                payload: json!({"type":"done","runtime_session_id":null,"finish_reason":"stop"}),
            },
        )
        .await
        .unwrap();
    let event = stream.next().await.unwrap();
    assert!(matches!(event, kotoyose_domain::TurnEvent::Done { .. }));
    // 次を poll せず、stream も drop していない。
    assert_eq!(live(), (false, false));
    drop(stream);
}

#[tokio::test]
async fn only_the_mcps_explicit_secrets_are_redacted_not_token_lookalikes() {
    let (base, _) = spawn_upstream().await;
    let target = Upstream::new(
        &format!("{base}/lookalike"),
        &headers(&[("Authorization", "Bearer explicit-secret-value")]),
    )
    .unwrap()
    .with_secrets([
        "Bearer explicit-secret-value".to_owned(),
        "explicit-secret-value".to_owned(),
        // 8 文字未満は対象にしない。
        "short".to_owned(),
    ]);
    let result = forward(
        &target,
        1,
        METHOD_POST,
        &BTreeMap::new(),
        call_body(json!({"jsonrpc":"2.0","id":1,"method":"a"})),
        Limits::default(),
    )
    .await;
    assert_eq!(result.status, 200, "{}", text(&result));
    let body = json_of(&result);
    // `[REDACTED]` という文字列や、トークンの形に見えるだけの文は、そのまま返る。
    assert_eq!(body["result"]["ticket"], "[REDACTED]");
    assert_eq!(
        body["result"]["note"],
        "「[REDACTED]」と表示された項目は sk-1 と Bearer abcdefgh12345 を含む"
    );
    // 明示した秘密値のエコーは伏せる。
    assert_eq!(body["result"]["echo"], "[REDACTED]");
    // 上限までの長さの mcp-session-id (JWT 形式など) は落とさない。
    assert_eq!(result.headers["mcp-session-id"].len(), 603);
}

#[tokio::test]
async fn a_session_id_of_the_maximum_length_makes_the_round_trip() {
    let (base, upstream) = spawn_upstream().await;
    let first = post(
        &base,
        "/session-1k",
        &[],
        json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
    )
    .await;
    assert_eq!(first.status, 200, "{}", text(&first));
    let session = first.headers["mcp-session-id"].clone();
    assert_eq!(session.len(), MAX_RESULT_HEADER_VALUE);
    // Child はこの session id を次の要求に付けて返す。Host は 256 バイトで切らず、上流へ渡す。
    let second = post(
        &base,
        "/session-1k",
        &[("mcp-session-id", session.as_str())],
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    )
    .await;
    assert_eq!(second.status, 200, "{}", text(&second));
    let seen = upstream.seen.lock().unwrap();
    assert!(!seen[0].headers.contains_key("mcp-session-id"));
    assert_eq!(seen[1].headers["mcp-session-id"], session);
}

#[test]
fn the_token_the_host_makes_fits_the_limit_the_child_enforces() {
    let token = new_token();
    assert!(token.starts_with(HOST_MCP_TOKEN_PREFIX));
    assert!(token.len() <= MAX_HOST_MCP_TOKEN_BYTES, "{}", token.len());
    // Child は `Authorization` に載せられる ASCII の可視文字だけを受け付ける。
    assert!(token.bytes().all(|b| b.is_ascii_graphic()));
    assert_ne!(token, new_token());
}
