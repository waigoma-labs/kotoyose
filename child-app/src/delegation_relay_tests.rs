use super::*;
use serde_json::json;
use tokio::io::AsyncWriteExt;

const TOKEN: &str = "kyd_fixture";
const TEST_TIMEOUT: Duration = Duration::from_secs(5);

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(TEST_TIMEOUT)
        .build()
        .unwrap()
}

#[tokio::test]
async fn rejects_invalid_routes_and_inactive_tokens() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let turn = connection
        .link
        .register(&json!({"delegation":{"token":TOKEN}}))
        .unwrap();
    let client = client();
    let url = &listener.state.url;
    let wrong = url.replace("/v1/mcp", "/wrong");
    for (method, url, token, expected) in [
        (Method::POST, url.as_str(), "unknown", 401),
        (Method::GET, url.as_str(), TOKEN, 404),
        (Method::POST, wrong.as_str(), TOKEN, 404),
    ] {
        assert_eq!(
            client
                .request(method, url)
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .status(),
            expected
        );
    }
    assert_eq!(
        client
            .post(url)
            .bearer_auth(TOKEN)
            .body(vec![0; MAX_BODY + 1])
            .send()
            .await
            .unwrap()
            .status(),
        413
    );
    drop(turn);
    assert_eq!(
        client
            .post(url)
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert!(connection.rx.try_recv().is_err());
}

#[tokio::test]
async fn replaces_reserved_mcp_and_forwards_http_response() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let turn = connection
        .link
        .register(&json!({"delegation":{"token":TOKEN}}))
        .unwrap()
        .unwrap();
    let mut mcps = BTreeMap::from([(
        RESERVED_MCP.to_owned(),
        McpServer::Http {
            url: "http://example.invalid/".into(),
            headers: BTreeMap::new(),
        },
    )]);
    turn.inject(&mut mcps);
    let McpServer::Http { url, headers } = &mcps[RESERVED_MCP] else {
        panic!("expected HTTP MCP")
    };
    assert_eq!(url, &listener.state.url);
    assert_eq!(headers["Authorization"], format!("Bearer {TOKEN}"));

    let outbox = Outbox::default();
    outbox.enable_data(true);
    let http = client()
        .post(url)
        .bearer_auth(TOKEN)
        .body("test request")
        .send();
    let host = async {
        let command = connection.next().await.unwrap();
        connection.forward(command, &outbox);
        let request = outbox.next().await;
        assert_eq!(request.envelope.kind, REQUEST);
        let request: RelayRequest = request.payload_as().unwrap();
        assert_eq!(request.token, TOKEN);
        assert_eq!(decode_body(&request.body).unwrap(), b"test request");
        connection
            .reply(&Frame::new(
                0,
                RESULT,
                json!(RelayResult {
                    id: request.id,
                    status: 201,
                    body: encode_body(b"reply"),
                    content_type: Some("application/json".into()),
                    headers: Default::default(),
                }),
            ))
            .unwrap();
    };
    let (response, ()) = tokio::time::timeout(TEST_TIMEOUT, async { tokio::join!(http, host) })
        .await
        .unwrap();
    let response = response.unwrap();
    assert_eq!(response.status(), 201);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(response.text().await.unwrap(), "reply");
    assert!(connection.rx.try_recv().is_err());
}

#[tokio::test]
async fn disconnect_and_turn_end_send_cancel() {
    for cause in ["disconnect", "turn end"] {
        let listener = Listener::start().await.unwrap();
        let mut connection = listener.connect();
        let turn = connection
            .link
            .register(&json!({"delegation":{"token":TOKEN}}))
            .unwrap();
        let url = reqwest::Url::parse(&listener.state.url).unwrap();
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", url.port().unwrap()))
            .await
            .unwrap();
        socket.write_all(format!("POST /v1/mcp HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {TOKEN}\r\nContent-Length: 2\r\n\r\n{{}}", listener.state.hosts[1]).as_bytes()).await.unwrap();
        let outbox = Outbox::default();
        outbox.enable_data(true);
        let command = tokio::time::timeout(TEST_TIMEOUT, connection.next())
            .await
            .unwrap()
            .unwrap();
        connection.forward(command, &outbox);
        let request: RelayRequest = outbox.next().await.payload_as().unwrap();
        match cause {
            "disconnect" => drop(socket),
            _ => drop(turn),
        }
        let command = tokio::time::timeout(TEST_TIMEOUT, connection.next())
            .await
            .unwrap()
            .unwrap();
        connection.forward(command, &outbox);
        let cancel = outbox.next().await;
        assert_eq!(cancel.envelope.kind, CANCEL);
        assert_eq!(cancel.payload_as::<RelayCancel>().unwrap().id, request.id);
    }
}

#[tokio::test]
async fn queue_saturation_is_reported_per_request() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let _turn = connection
        .link
        .register(&json!({"delegation":{"token":TOKEN}}))
        .unwrap();
    let outbox = Outbox::default();
    // relay は同一レーンを使う。データを読み出さずレーンの上限まで詰める。
    while outbox.push(Frame::new(0, "fixture", json!({}))) {}
    let http = client()
        .post(&listener.state.url)
        .bearer_auth(TOKEN)
        .body("{}")
        .send();
    let forward = async {
        let command = connection.next().await.unwrap();
        connection.forward(command, &outbox);
    };
    let (response, ()) = tokio::join!(http, forward);
    assert_eq!(response.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(connection.pending.is_empty());

    let (reply, response) = oneshot::channel();
    connection.pending.insert(17, reply);
    let permit = listener.state.capacity.clone().try_acquire_owned().unwrap();
    connection.forward(Command::Cancel(17, permit), &outbox);
    assert!(matches!(
        response.await.unwrap(),
        Err(StatusCode::SERVICE_UNAVAILABLE)
    ));
    assert!(connection.pending.is_empty());
}

#[tokio::test]
async fn origin_and_nonlocal_host_are_rejected_before_body() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let _turn = connection
        .link
        .register(&json!({"delegation":{"token":TOKEN}}))
        .unwrap();
    for (header, value) in [
        (header::HOST, "example.invalid"),
        (header::ORIGIN, "http://localhost"),
    ] {
        let response = client()
            .post(&listener.state.url)
            .bearer_auth(TOKEN)
            .header(header, value)
            .body(vec![0; MAX_BODY + 1])
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
    }
    assert!(connection.rx.try_recv().is_err());
    let response = client()
        .post(&listener.state.url)
        .header(header::HOST, &listener.state.hosts[1])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn idle_socket_releases_its_listener_slot() {
    use tokio::io::AsyncReadExt;
    let listener = Listener::start().await.unwrap();
    let mut sockets = Vec::new();
    for _ in 0..(MAX_IN_FLIGHT * 2) {
        sockets.push(
            tokio::net::TcpStream::connect(&listener.state.hosts[0])
                .await
                .unwrap(),
        );
    }
    let read = tokio::time::timeout(
        READ_LIMIT + Duration::from_secs(1),
        sockets[0].read(&mut [0; 256]),
    )
    .await;
    assert!(
        read.is_ok(),
        "the listener did not close the idle connection"
    );
    let response = client().post(&listener.state.url).send().await.unwrap();
    assert_eq!(response.status(), 401);
}

// ---------------------------------------------------------------------------
// Host MCP の中継 (`kyh_`)

const HOST_TOKEN: &str = "kyh_fixture";

fn host_url(listener: &Listener, name: &str) -> String {
    format!("{}/{name}", listener.state.host_mcp_url)
}

fn port(listener: &Listener) -> u16 {
    reqwest::Url::parse(&listener.state.url)
        .unwrap()
        .port()
        .unwrap()
}

/// `/host-mcp/<name>` を、URL の正規化 (`..` の解決など) を通さずにそのまま送って状態コードを返す。
async fn raw_status(listener: &Listener, method: &str, name: &str) -> u16 {
    use tokio::io::AsyncReadExt;
    let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port(listener)))
        .await
        .unwrap();
    let request = format!(
        "{method} {HOST_MCP_PATH}{name} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {HOST_TOKEN}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
        listener.state.hosts[0]
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(TEST_TIMEOUT, socket.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&response);
    text.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// 本文だけが空の POST を、接続を開いたままにして送る (応答を待たない)。
async fn open_request(listener: &Listener, token: &str, name: &str) -> tokio::net::TcpStream {
    let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port(listener)))
        .await
        .unwrap();
    let request = format!(
        "POST {HOST_MCP_PATH}{name} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\nContent-Length: 2\r\n\r\n{{}}",
        listener.state.hosts[0]
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    socket
}

/// そのトークンの、まだ空いている同時要求の枠の数。
fn free_slots(listener: &Listener, token: &str) -> usize {
    listener.state.tokens.lock().unwrap()[token]
        .host_mcp
        .as_ref()
        .unwrap()
        .slots
        .available_permits()
}

async fn until(mut done: impl FnMut() -> bool) {
    tokio::time::timeout(TEST_TIMEOUT, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("condition was not reached in time");
}

#[tokio::test]
async fn a_host_mcp_the_child_did_not_approve_is_403_and_never_reaches_the_host() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let _turn = connection
        .link
        .register_host_mcps(HOST_TOKEN, &["docs".to_owned()])
        .unwrap()
        .unwrap();
    // 経路として使えない名前 (Host の slug の規則に合わない・予約名・長すぎる) は 404 で、承認の判断まで進まない。
    for name in [".", "..", "a..b", "a%2Fb", "kotoyose", &"a".repeat(129)] {
        assert_eq!(raw_status(&listener, "POST", name).await, 404, "{name}");
    }
    assert_eq!(
        client()
            .post(host_url(&listener, "a..b"))
            .bearer_auth(HOST_TOKEN)
            .body("{}")
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    // 名前が経路として正しく、承認されていないだけのものは 403 (404 ではない)。
    for name in ["wiki", "docs-2", "DOCS", "docs."] {
        let response = client()
            .post(host_url(&listener, name))
            .bearer_auth(HOST_TOKEN)
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403, "{name}");
    }
    let response = client()
        .delete(host_url(&listener, "wiki"))
        .bearer_auth(HOST_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 403);
    assert!(
        connection.rx.try_recv().is_err(),
        "nothing may be queued for the host"
    );
}

#[tokio::test]
async fn no_approved_mcps_means_no_token() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    assert!(
        connection
            .link
            .register_host_mcps(HOST_TOKEN, &[])
            .unwrap()
            .is_none()
    );
    let response = client()
        .post(host_url(&listener, "docs"))
        .bearer_auth(HOST_TOKEN)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 401);
    assert!(connection.rx.try_recv().is_err());
    // トークンの種類と名前の形は登録の時点でも確かめる。
    assert!(
        connection
            .link
            .register_host_mcps("kyd_wrong", &["docs".to_owned()])
            .is_err()
    );
    assert!(
        connection
            .link
            .register_host_mcps(HOST_TOKEN, &["a/b".to_owned()])
            .is_err()
    );
}

#[tokio::test]
async fn get_is_405_and_token_kinds_do_not_cross_over() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let _host = connection
        .link
        .register_host_mcps(HOST_TOKEN, &["docs".to_owned()])
        .unwrap()
        .unwrap();
    let _delegation = connection
        .link
        .register(&json!({"delegation":{"token":TOKEN}}))
        .unwrap()
        .unwrap();
    let docs = host_url(&listener, "docs");
    for (method, url, token, expected) in [
        (Method::GET, docs.as_str(), HOST_TOKEN, 405),
        (Method::PUT, docs.as_str(), HOST_TOKEN, 405),
        // `kyd_` で Host MCP のパス。
        (Method::POST, docs.as_str(), TOKEN, 403),
        // `kyh_` で Host MCP 以外のパス。
        (Method::POST, listener.state.url.as_str(), HOST_TOKEN, 403),
        (
            Method::POST,
            &listener.state.url.replace("/v1/mcp", "/other"),
            HOST_TOKEN,
            404,
        ),
        (
            Method::POST,
            &format!("{}/", listener.state.host_mcp_url),
            HOST_TOKEN,
            404,
        ),
        (
            Method::POST,
            &format!("{}/docs/extra", listener.state.host_mcp_url),
            HOST_TOKEN,
            404,
        ),
        (Method::POST, docs.as_str(), "unknown", 401),
    ] {
        let response = client()
            .request(method.clone(), url)
            .bearer_auth(token)
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{method} {url} {token}");
    }
    assert!(connection.rx.try_recv().is_err());
}

#[tokio::test]
async fn host_mcp_requests_carry_the_mcp_method_and_only_allowed_short_headers() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let turn = connection
        .link
        .register_host_mcps(HOST_TOKEN, &["docs".to_owned(), "wiki".to_owned()])
        .unwrap()
        .unwrap();
    let mut mcps = BTreeMap::from([(
        "wiki".to_owned(),
        McpServer::Http {
            url: "http://child.invalid/own".into(),
            headers: BTreeMap::new(),
        },
    )]);
    turn.inject_host_mcps(&mut mcps);
    let McpServer::Http { url, headers } = &mcps["docs"] else {
        panic!("expected HTTP MCP")
    };
    assert_eq!(url, &host_url(&listener, "docs"));
    assert_eq!(headers["Authorization"], format!("Bearer {HOST_TOKEN}"));
    // Child 自身の同名の MCP は上書きしない。
    let McpServer::Http { url, .. } = &mcps["wiki"] else {
        panic!("expected HTTP MCP")
    };
    assert_eq!(url, "http://child.invalid/own");

    let outbox = Outbox::default();
    outbox.enable_data(true);
    for (method, body, expected_method) in [
        (Method::POST, "{\"jsonrpc\":\"2.0\"}", "POST"),
        (Method::DELETE, "", "DELETE"),
    ] {
        let http = client()
            .request(method, host_url(&listener, "docs"))
            .bearer_auth(HOST_TOKEN)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header("mcp-session-id", "session-1")
            .header("mcp-protocol-version", "2025-06-18")
            .header("x-evil", "1")
            .header(header::COOKIE, "a=b")
            .header("last-event-id", "x".repeat(MAX_REQUEST_HEADER_VALUE + 1))
            .body(body)
            .send();
        let host = async {
            let command = connection.next().await.unwrap();
            connection.forward(command, &outbox);
            let request: RelayRequest = outbox.next().await.payload_as().unwrap();
            connection
                .reply(&Frame::new(
                    0,
                    RESULT,
                    json!(RelayResult {
                        id: request.id,
                        status: 200,
                        body: encode_body(b"ok"),
                        content_type: None,
                        headers: Default::default(),
                    }),
                ))
                .unwrap();
            request
        };
        let (response, request) =
            tokio::time::timeout(TEST_TIMEOUT, async { tokio::join!(http, host) })
                .await
                .unwrap();
        assert_eq!(response.unwrap().status(), 200);
        assert_eq!(request.token, HOST_TOKEN);
        assert_eq!(request.mcp.as_deref(), Some("docs"));
        assert_eq!(request.method, expected_method);
        assert_eq!(decode_body(&request.body).unwrap(), body.as_bytes());
        assert_eq!(
            request.headers,
            BTreeMap::from([
                (
                    "accept".to_owned(),
                    "application/json, text/event-stream".to_owned()
                ),
                ("content-type".to_owned(), "application/json".to_owned()),
                ("mcp-protocol-version".to_owned(), "2025-06-18".to_owned()),
                ("mcp-session-id".to_owned(), "session-1".to_owned()),
            ])
        );
    }
    // 委譲の要求は従来の形のまま (mcp なし、POST、ヘッダーなし)。
    let _delegation = connection
        .link
        .register(&json!({"delegation":{"token":TOKEN}}))
        .unwrap()
        .unwrap();
    let http = client()
        .post(&listener.state.url)
        .bearer_auth(TOKEN)
        .header("mcp-session-id", "s")
        .body("{}")
        .send();
    let host = async {
        let command = connection.next().await.unwrap();
        connection.forward(command, &outbox);
        let request: RelayRequest = outbox.next().await.payload_as().unwrap();
        connection
            .reply(&Frame::new(
                0,
                RESULT,
                json!(RelayResult {
                    id: request.id,
                    status: 200,
                    body: String::new(),
                    content_type: None,
                    headers: Default::default(),
                }),
            ))
            .unwrap();
        request
    };
    let (response, request) = tokio::join!(http, host);
    assert_eq!(response.unwrap().status(), 200);
    assert_eq!(
        serde_json::to_value(request).unwrap()["token"],
        json!(TOKEN)
    );
}

fn reply(status: u16, content_type: Option<&str>, headers: &[(&str, &str)]) -> RelayResult {
    RelayResult {
        id: 1,
        status,
        body: encode_body(b"body"),
        content_type: content_type.map(str::to_owned),
        headers: headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
    }
}

#[test]
fn result_headers_are_narrowed_to_content_type_and_session_id_and_validated() {
    // 余計なヘッダーは捨てる。
    let response = http_response(reply(
        200,
        Some("application/json"),
        &[
            ("content-type", "text/event-stream"),
            ("Mcp-Session-Id", "abc"),
            ("set-cookie", "a=b"),
            ("location", "http://evil.invalid"),
            ("x-evil", "1"),
        ],
    ));
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(response.headers()["mcp-session-id"], "abc");
    assert!(response.headers().get(header::SET_COOKIE).is_none());
    assert!(response.headers().get(header::LOCATION).is_none());
    assert!(response.headers().get("x-evil").is_none());
    // content_type が無ければ headers の content-type を使う。
    let response = http_response(reply(200, None, &[("content-type", "text/event-stream")]));
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    // 長すぎる値と制御文字を含む値は載せない (応答自体は返す)。
    for bad in [
        "x".repeat(MAX_RESULT_HEADER_VALUE + 1),
        "abc\r\nSet-Cookie: a=b".to_owned(),
        "a\u{7f}b".to_owned(),
        "tab\there".to_owned(),
        String::new(),
    ] {
        let response = http_response(reply(200, Some(&bad), &[("mcp-session-id", bad.as_str())]));
        assert_eq!(response.status(), 200);
        assert!(
            response.headers().get(header::CONTENT_TYPE).is_none(),
            "{bad:?}"
        );
        assert!(
            response.headers().get("mcp-session-id").is_none(),
            "{bad:?}"
        );
    }
    // 上限ちょうどの値は載る。
    let long = "x".repeat(MAX_RESULT_HEADER_VALUE);
    let response = http_response(reply(200, None, &[("mcp-session-id", long.as_str())]));
    assert_eq!(response.headers()["mcp-session-id"], long.as_str());
    // MCP の応答でない状態は返さない。
    for status in [101, 199, 600, 99] {
        assert_eq!(
            http_response(reply(status, None, &[])).status(),
            StatusCode::BAD_GATEWAY,
            "{status}"
        );
    }
    for status in [200, 202, 403, 429, 500] {
        assert_eq!(http_response(reply(status, None, &[])).status(), status);
    }
}

#[tokio::test]
async fn the_fifth_concurrent_request_of_a_token_is_429_and_the_link_stays_up() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let _turn = connection
        .link
        .register_host_mcps(HOST_TOKEN, &["docs".to_owned()])
        .unwrap()
        .unwrap();
    // 別の turn (トークン) の枠は共有しない。
    let _other = connection
        .link
        .register_host_mcps("kyh_other", &["docs".to_owned()])
        .unwrap()
        .unwrap();
    let outbox = Outbox::default();
    outbox.enable_data(true);
    let pending: Vec<_> = (0..MAX_PER_TOKEN)
        .map(|_| {
            let url = host_url(&listener, "docs");
            tokio::spawn(async move {
                client()
                    .post(url)
                    .bearer_auth(HOST_TOKEN)
                    .body("{}")
                    .send()
                    .await
                    .map(|response| response.status())
            })
        })
        .collect();
    let mut ids = Vec::new();
    for _ in 0..MAX_PER_TOKEN {
        let command = tokio::time::timeout(TEST_TIMEOUT, connection.next())
            .await
            .unwrap()
            .unwrap();
        connection.forward(command, &outbox);
        let request: RelayRequest = outbox.next().await.payload_as().unwrap();
        ids.push(request.id);
    }
    let fifth = client()
        .post(host_url(&listener, "docs"))
        .bearer_auth(HOST_TOKEN)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(fifth.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(
        connection.rx.try_recv().is_err(),
        "the 5th request must not reach the host"
    );
    // ほかの turn のトークンは影響を受けない。
    let other = tokio::spawn({
        let url = host_url(&listener, "docs");
        async move {
            client()
                .post(url)
                .bearer_auth("kyh_other")
                .body("{}")
                .send()
                .await
                .map(|response| response.status())
        }
    });
    let command = tokio::time::timeout(TEST_TIMEOUT, connection.next())
        .await
        .unwrap()
        .unwrap();
    connection.forward(command, &outbox);
    let request: RelayRequest = outbox.next().await.payload_as().unwrap();
    assert_eq!(request.token, "kyh_other");
    let answer = |id| {
        Frame::new(
            0,
            RESULT,
            json!(RelayResult {
                id,
                status: 200,
                body: String::new(),
                content_type: None,
                headers: Default::default(),
            }),
        )
    };
    connection.reply(&answer(request.id)).unwrap();
    assert_eq!(other.await.unwrap().unwrap(), 200);
    // 1 件終わると枠が空き、リンクは切れていないので次の要求が通る。
    connection.reply(&answer(ids[0])).unwrap();
    let mut finished = false;
    for _ in 0..50 {
        if pending[0].is_finished() {
            finished = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(finished);
    let sixth = tokio::spawn({
        let url = host_url(&listener, "docs");
        async move {
            client()
                .post(url)
                .bearer_auth(HOST_TOKEN)
                .body("{}")
                .send()
                .await
                .map(|response| response.status())
        }
    });
    let command = tokio::time::timeout(TEST_TIMEOUT, connection.next())
        .await
        .unwrap()
        .unwrap();
    connection.forward(command, &outbox);
    let request: RelayRequest = outbox.next().await.payload_as().unwrap();
    connection.reply(&answer(request.id)).unwrap();
    assert_eq!(sixth.await.unwrap().unwrap(), 200);
    for id in &ids[1..] {
        connection.reply(&answer(*id)).unwrap();
    }
    for task in pending {
        assert_eq!(task.await.unwrap().unwrap(), 200);
    }
}

#[test]
fn route_name_matches_the_hosts_slug_rule_and_rejects_the_reserved_name() {
    for good in [
        "docs",
        "a.b",
        "a-b_c",
        "A1",
        "docs.",
        "v1.2.3",
        &"a".repeat(128),
    ] {
        assert!(route_name(good), "{good}");
        assert!(kotoyose_domain::valid_slug(good), "{good}");
    }
    for bad in [
        "",
        ".",
        "..",
        "a..b",
        "...",
        "a/b",
        "a b",
        "a%2Fb",
        "a:b",
        "日本語",
        "kotoyose",
        &"a".repeat(129),
    ] {
        assert!(!route_name(bad), "{bad:?}");
    }
    // Host の `valid_slug` が受けるものは、長さと予約名を除いて同じ。
    assert!(kotoyose_domain::valid_slug("kotoyose"));
}

#[tokio::test]
async fn host_mcp_registration_checks_names_and_the_token_shape() {
    let listener = Listener::start().await.unwrap();
    let connection = listener.connect();
    for name in ["..", ".", "a..b", "kotoyose", "a/b", ""] {
        assert!(
            connection
                .link
                .register_host_mcps(HOST_TOKEN, &["docs".to_owned(), name.to_owned()])
                .is_err(),
            "{name:?}"
        );
    }
    let long = format!(
        "{HOST_MCP_TOKEN_PREFIX}{}",
        "a".repeat(MAX_HOST_MCP_TOKEN_BYTES)
    );
    let exact = format!(
        "{HOST_MCP_TOKEN_PREFIX}{}",
        "a".repeat(MAX_HOST_MCP_TOKEN_BYTES - 4)
    );
    for bad in [
        long.as_str(),
        "kyh_has space",
        "kyh_new\nline",
        "kyh_tab\t",
        "kyh_\u{7f}",
        "kyh_é",
        "kyd_wrong",
        "",
    ] {
        assert!(!host_token(bad), "{bad:?}");
        assert!(
            connection
                .link
                .register_host_mcps(bad, &["docs".to_owned()])
                .is_err(),
            "{bad:?}"
        );
    }
    assert!(host_token(&exact));
    assert!(host_token("kyh_0123456789abcdef"));
    let _turn = connection
        .link
        .register_host_mcps(&exact, &["docs".to_owned()])
        .unwrap()
        .unwrap();
    // 失敗した登録は何も残さない。
    assert_eq!(listener.state.tokens.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_duplicate_token_is_refused_and_leaves_the_first_one_working() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let first = connection
        .link
        .register_host_mcps(HOST_TOKEN, &["docs".to_owned()])
        .unwrap()
        .unwrap();
    // 同じ `kyh_` を 2 度 (別の名前でも) 登録できない。
    for names in [vec!["docs".to_owned()], vec!["wiki".to_owned()]] {
        let error = connection
            .link
            .register_host_mcps(HOST_TOKEN, &names)
            .err()
            .expect("duplicate token");
        assert!(error.to_string().contains("duplicate"), "{error}");
    }
    // 別の接続 (別の turn の Link) からでも同じ。
    assert!(
        listener
            .connect()
            .link
            .register_host_mcps(HOST_TOKEN, &["docs".to_owned()])
            .is_err()
    );
    // 失敗した登録の後始末で最初のトークンが消えることはなく、wiki は許可されたままにならない。
    assert_eq!(listener.state.tokens.lock().unwrap().len(), 1);
    let docs = client()
        .post(host_url(&listener, "docs"))
        .bearer_auth(HOST_TOKEN)
        .body("{}")
        .send();
    let command = tokio::select! {
        result = docs => panic!("first token stopped working: {:?}", result.unwrap().status()),
        command = connection.next() => command.unwrap(),
    };
    assert!(matches!(command, Command::Request(..)));
    let wiki = client()
        .post(host_url(&listener, "wiki"))
        .bearer_auth(HOST_TOKEN)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(wiki.status(), 403);
    // 終わった turn のトークンは、次の turn が同じ値で登録し直せる。
    drop(first);
    assert!(
        connection
            .link
            .register_host_mcps(HOST_TOKEN, &["docs".to_owned()])
            .is_ok()
    );
}

#[tokio::test]
async fn a_disconnected_client_gives_its_slot_back() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let _turn = connection
        .link
        .register_host_mcps(HOST_TOKEN, &["docs".to_owned()])
        .unwrap()
        .unwrap();
    let outbox = Outbox::default();
    outbox.enable_data(true);
    let mut sockets = Vec::new();
    for _ in 0..MAX_PER_TOKEN {
        sockets.push(open_request(&listener, HOST_TOKEN, "docs").await);
        let command = tokio::time::timeout(TEST_TIMEOUT, connection.next())
            .await
            .unwrap()
            .unwrap();
        connection.forward(command, &outbox);
        let _: RelayRequest = outbox.next().await.payload_as().unwrap();
    }
    assert_eq!(free_slots(&listener, HOST_TOKEN), 0);
    assert_eq!(
        listener.state.capacity.available_permits(),
        MAX_IN_FLIGHT - MAX_PER_TOKEN
    );
    let full = client()
        .post(host_url(&listener, "docs"))
        .bearer_auth(HOST_TOKEN)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(full.status(), StatusCode::TOO_MANY_REQUESTS);
    // 1 本切ると、その枠が戻り、Host へ cancel が出る。
    drop(sockets.remove(0));
    until(|| free_slots(&listener, HOST_TOKEN) == 1).await;
    let command = tokio::time::timeout(TEST_TIMEOUT, connection.next())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(command, Command::Cancel(..)));
    connection.forward(command, &outbox);
    assert_eq!(outbox.next().await.envelope.kind, CANCEL);
    until(|| listener.state.capacity.available_permits() == MAX_IN_FLIGHT - MAX_PER_TOKEN + 1)
        .await;
    // 戻った枠で次の要求が通る (429 ではない)。
    sockets.push(open_request(&listener, HOST_TOKEN, "docs").await);
    let command = tokio::time::timeout(TEST_TIMEOUT, connection.next())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(command, Command::Request(..)));
    assert_eq!(free_slots(&listener, HOST_TOKEN), 0);
    // 残りを全部切ると、枠はすべて戻る。
    drop(sockets);
    until(|| free_slots(&listener, HOST_TOKEN) == MAX_PER_TOKEN).await;
}

#[tokio::test]
async fn when_the_global_capacity_is_gone_the_request_is_503_and_its_token_slot_comes_back() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let tokens: Vec<String> = (0..=MAX_IN_FLIGHT / MAX_PER_TOKEN)
        .map(|index| format!("kyh_token{index}"))
        .collect();
    let _turns: Vec<_> = tokens
        .iter()
        .map(|token| {
            connection
                .link
                .register_host_mcps(token, &["docs".to_owned()])
                .unwrap()
                .unwrap()
        })
        .collect();
    // 4 つのトークンで 4 件ずつ、全体の枠 (16) をちょうど使い切る。
    let mut sockets = Vec::new();
    let mut held = Vec::new();
    for token in &tokens[..MAX_IN_FLIGHT / MAX_PER_TOKEN] {
        for _ in 0..MAX_PER_TOKEN {
            sockets.push(open_request(&listener, token, "docs").await);
            held.push(
                tokio::time::timeout(TEST_TIMEOUT, connection.next())
                    .await
                    .unwrap()
                    .unwrap(),
            );
        }
    }
    assert_eq!(listener.state.capacity.available_permits(), 0);
    // 17 件目 (まだ枠のあるトークン) は 503。Host へは出ず、そのトークンの枠は戻っている。
    let last = tokens.last().unwrap();
    assert_eq!(free_slots(&listener, last), MAX_PER_TOKEN);
    let response = client()
        .post(host_url(&listener, "docs"))
        .bearer_auth(last)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(free_slots(&listener, last), MAX_PER_TOKEN);
    assert!(connection.try_next().is_none());
    // 1 件終わると全体の枠が空き、同じトークンの要求が通る。
    drop(sockets.pop());
    until(|| {
        listener.state.capacity.available_permits() == 0 && free_slots(&listener, &tokens[3]) == 1
    })
    .await;
    let command = tokio::time::timeout(TEST_TIMEOUT, connection.next())
        .await
        .unwrap()
        .unwrap();
    // 切れた要求の cancel を処理すると、その全体の枠が戻る。
    assert!(matches!(command, Command::Cancel(..)));
    drop(command);
    until(|| listener.state.capacity.available_permits() == 1).await;
    let late = open_request(&listener, last, "docs").await;
    let command = tokio::time::timeout(TEST_TIMEOUT, connection.next())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(command, Command::Request(..)));
    drop((late, held, sockets));
}

#[tokio::test]
async fn a_host_mcp_request_during_turn_end_is_401_and_so_is_the_next_one() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let turn = connection
        .link
        .register_host_mcps(HOST_TOKEN, &["docs".to_owned()])
        .unwrap()
        .unwrap();
    let in_flight = tokio::spawn({
        let url = host_url(&listener, "docs");
        async move {
            client()
                .post(url)
                .bearer_auth(HOST_TOKEN)
                .body("{}")
                .send()
                .await
                .map(|response| response.status())
        }
    });
    let command = tokio::time::timeout(TEST_TIMEOUT, connection.next())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(command, Command::Request(..)));
    // turn が終わる (トークンが外れる) と、待っていた要求は 401 で終わる。
    drop(turn);
    assert_eq!(in_flight.await.unwrap().unwrap(), 401);
    // 終わった後の要求も 401 で、Host へは出ない。
    let after = client()
        .post(host_url(&listener, "docs"))
        .bearer_auth(HOST_TOKEN)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(after.status(), 401);
    // 待っていた要求の cancel だけが Host へ出る。
    let command = tokio::time::timeout(TEST_TIMEOUT, connection.next())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(command, Command::Cancel(..)));
    assert!(connection.try_next().is_none());
}

#[test]
fn only_the_session_id_may_be_long_in_a_request_and_the_frame_still_fits() {
    let mut map = header::HeaderMap::new();
    let long = "\"".repeat(MAX_RESULT_HEADER_VALUE);
    map.insert("mcp-session-id", long.parse().unwrap());
    map.insert(
        header::CONTENT_TYPE,
        "\"".repeat(MAX_REQUEST_HEADER_VALUE).parse().unwrap(),
    );
    map.insert(
        header::ACCEPT,
        "\"".repeat(MAX_REQUEST_HEADER_VALUE).parse().unwrap(),
    );
    map.insert(
        "mcp-protocol-version",
        "\"".repeat(MAX_REQUEST_HEADER_VALUE).parse().unwrap(),
    );
    let kept = request_headers(&map);
    assert_eq!(kept.len(), 4);
    assert_eq!(kept["mcp-session-id"].len(), MAX_RESULT_HEADER_VALUE);
    // 1 バイト超えると、session id もほかの値も捨てる。
    map.insert(
        "mcp-session-id",
        "s".repeat(MAX_RESULT_HEADER_VALUE + 1).parse().unwrap(),
    );
    map.insert(
        "mcp-protocol-version",
        "v".repeat(MAX_REQUEST_HEADER_VALUE + 1).parse().unwrap(),
    );
    let kept = request_headers(&map);
    assert!(!kept.contains_key("mcp-session-id") && !kept.contains_key("mcp-protocol-version"));
    assert_eq!(kept.len(), 2);
    // ほかのヘッダーは 257 バイトで落ちる (session id だけ長くしても広がらない)。
    let mut map = header::HeaderMap::new();
    map.insert(
        header::ACCEPT,
        "a".repeat(MAX_REQUEST_HEADER_VALUE + 1).parse().unwrap(),
    );
    assert!(request_headers(&map).is_empty());

    // JSON のエスケープで最大 2 倍になる値と、本文の最大の長さでも、要求のフレームは上限に収まる。
    let mut map = header::HeaderMap::new();
    for name in REQUEST_HEADERS {
        map.insert(
            name,
            "\"".repeat(max_request_header_value(name)).parse().unwrap(),
        );
    }
    let mut request = RelayRequest::new(
        u64::MAX,
        format!(
            "{HOST_MCP_TOKEN_PREFIX}{}",
            "\\".repeat(MAX_HOST_MCP_TOKEN_BYTES - HOST_MCP_TOKEN_PREFIX.len())
        ),
        encode_body(&vec![0xff; MAX_BODY]),
    );
    request.mcp = Some("m".repeat(kotoyose_protocol::MAX_HOST_MCP_NAME_BYTES));
    request.method = METHOD_DELETE.into();
    request.headers = request_headers(&map);
    assert_eq!(request.headers.len(), 4);
    let frame = Frame::try_new(0, REQUEST, serde_json::to_value(request).unwrap())
        .expect("a worst-case request fits the relay record");
    assert!(frame.body.len() <= MAX_RELAY_RECORD);
}

#[tokio::test]
async fn a_long_session_id_makes_the_round_trip() {
    let listener = Listener::start().await.unwrap();
    let mut connection = listener.connect();
    let _turn = connection
        .link
        .register_host_mcps(HOST_TOKEN, &["docs".to_owned()])
        .unwrap()
        .unwrap();
    let outbox = Outbox::default();
    outbox.enable_data(true);
    // JWT 形式のような長い session id を、上流が最初の応答で発行する。
    let session = format!("eyJ{}", "a".repeat(MAX_RESULT_HEADER_VALUE - 3));
    assert_eq!(session.len(), MAX_RESULT_HEADER_VALUE);
    let mut seen = Vec::new();
    for round in 0..2 {
        let mut call = client()
            .post(host_url(&listener, "docs"))
            .bearer_auth(HOST_TOKEN)
            .body("{}");
        if round == 1 {
            call = call.header("mcp-session-id", &session);
        }
        let http = call.send();
        let host = async {
            let command = connection.next().await.unwrap();
            connection.forward(command, &outbox);
            let request: RelayRequest = outbox.next().await.payload_as().unwrap();
            let id = request.id;
            seen.push(request.headers.get("mcp-session-id").cloned());
            connection
                .reply(&Frame::new(
                    0,
                    RESULT,
                    json!(RelayResult {
                        id,
                        status: 200,
                        body: encode_body(b"ok"),
                        content_type: None,
                        headers: BTreeMap::from([("mcp-session-id".to_owned(), session.clone())]),
                    }),
                ))
                .unwrap();
        };
        let (response, ()) = tokio::time::timeout(TEST_TIMEOUT, async { tokio::join!(http, host) })
            .await
            .unwrap();
        let response = response.unwrap();
        assert_eq!(response.status(), 200);
        // 応答の session id はそのまま CLI に届き、CLI が次の要求に付けて返す。
        assert_eq!(response.headers()["mcp-session-id"], session.as_str());
    }
    assert_eq!(seen, [None, Some(session)]);
}
