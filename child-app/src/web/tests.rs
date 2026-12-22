use super::access::CODE_TTL;
use super::*;
use axum::body::{Body, to_bytes};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

#[test]
fn authorization_is_random_and_rejects_ambiguous_headers() {
    let access = Access::new(43210);
    let now = Instant::now();
    let code = access.issue(now).unwrap();
    let token = access.exchange(&code, now).unwrap().unwrap();
    for value in [&code, &token] {
        assert_eq!(URL_SAFE_NO_PAD.decode(value).unwrap().len(), 32);
    }
    assert_ne!(code, token);
    let mut request = Request::post("/api/settings")
        .header(header::HOST, &access.host)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::ORIGIN, &access.origin)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(Body::empty())
        .unwrap();
    assert_eq!(access.check(&request), Ok(true));
    for (name, value, status) in [
        (header::HOST, access.host.as_str(), StatusCode::FORBIDDEN),
        (
            header::AUTHORIZATION,
            "Bearer other",
            StatusCode::UNAUTHORIZED,
        ),
        (header::ORIGIN, "null", StatusCode::FORBIDDEN),
        (
            header::CONTENT_TYPE,
            "text/plain",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
    ] {
        let mut duplicate = Request::builder()
            .method(Method::POST)
            .uri("/api/settings")
            .body(Body::empty())
            .unwrap();
        *duplicate.headers_mut() = request.headers().clone();
        duplicate
            .headers_mut()
            .append(name, HeaderValue::from_str(value).unwrap());
        assert_eq!(access.check(&duplicate), Err(status));
    }
    *request.uri_mut() = "http://elsewhere.invalid/api/settings".parse().unwrap();
    assert_eq!(access.check(&request), Err(StatusCode::FORBIDDEN));
}

#[test]
fn codes_are_independent_single_use_and_expire_at_two_minutes() {
    let access = Access::new(43210);
    let now = Instant::now();
    let first = access.issue(now).unwrap();
    let second = access.issue(now).unwrap();
    assert_ne!(first, second);
    let token = access
        .exchange(&first, now + CODE_TTL - Duration::from_millis(1))
        .unwrap()
        .unwrap();
    assert!(
        access
            .exchange(&first, now + CODE_TTL - Duration::from_millis(1))
            .unwrap()
            .is_none()
    );
    assert!(access.exchange(&second, now + CODE_TTL).unwrap().is_none());
    assert!(!access.accepts(&first));
    assert!(access.accepts(&token));
}

fn test_router(home: PathBuf) -> (Arc<Access>, Arc<Control>, Router) {
    let access = Arc::new(Access::new(43210));
    let state = Arc::new(Control::new(|| {}));
    let (commands, _inbox) = mpsc::channel(1);
    let (activity, _requests) = watch::channel(Instant::now());
    let app = router(Web {
        home,
        state: state.clone(),
        commands,
        access: access.clone(),
        activity,
        confirmations: Arc::default(),
        logins: Arc::default(),
    });
    (access, state, app)
}

async fn body_json(response: Response) -> serde_json::Value {
    let raw = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    serde_json::from_slice(&raw).unwrap()
}

async fn call_api(
    app: &Router,
    access: &Access,
    token: &str,
    path: &str,
    body: Option<serde_json::Value>,
) -> Response {
    let mut request = Request::builder()
        .uri(path)
        .header(header::HOST, &access.host)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    let body = match body {
        Some(value) => {
            request = request
                .method(Method::POST)
                .header(header::ORIGIN, &access.origin)
                .header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    app.clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn folders_lists_home_without_a_path() {
    const PROFILE: &str = "KOTOYOSE_FOLDERS_TEST_PROFILE";
    if std::env::var_os(PROFILE).is_none() {
        let home = tempfile::tempdir().unwrap();
        for name in ["a", "b"] {
            std::fs::create_dir(home.path().join(name)).unwrap();
        }
        std::fs::write(home.path().join("file"), "").unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "web::tests::folders_lists_home_without_a_path",
                "--nocapture",
            ])
            .env(PROFILE, home.path())
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        return;
    }

    let home = PathBuf::from(std::env::var_os(PROFILE).unwrap())
        .canonicalize()
        .unwrap();
    let (access, _, app) = test_router(PathBuf::new());
    let now = Instant::now();
    let code = access.issue(now).unwrap();
    let token = access.exchange(&code, now).unwrap().unwrap();
    let response = call_api(&app, &access, &token, "/api/folders", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let shown = kotoyose_runtime::folders::shown;
    assert_eq!(
        body_json(response).await,
        json!({
            "path": shown(&home),
            "parent": home.parent().map(shown),
            "directories": [
                { "name": "a", "path": shown(&home.join("a")) },
                { "name": "b", "path": shown(&home.join("b")) },
            ],
            "truncated": false,
        }),
    );
}

#[tokio::test]
async fn folders_lists_a_path_and_its_parent() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let path = parent.join("sample workspace");
    std::fs::create_dir_all(path.join("nested")).unwrap();
    let shown = kotoyose_runtime::folders::shown;
    let response = request_folder_path(&shown(&path)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        body_json(response).await,
        json!({
            "path": shown(&path),
            "parent": shown(&parent),
            "directories": [{ "name": "nested", "path": shown(&path.join("nested")) }],
            "truncated": false,
        }),
    );
}

async fn request_folder_path(path: &str) -> Response {
    let mut url = reqwest::Url::parse("http://child.test/api/folders").unwrap();
    url.query_pairs_mut().append_pair("path", path);
    let uri = format!("{}?{}", url.path(), url.query().unwrap());
    let (access, _, app) = test_router(PathBuf::new());
    let now = Instant::now();
    let code = access.issue(now).unwrap();
    let token = access.exchange(&code, now).unwrap().unwrap();
    call_api(&app, &access, &token, &uri, None).await
}

#[tokio::test]
async fn folders_returns_not_found_for_a_missing_folder() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("missing");
    let response = request_folder_path(&kotoyose_runtime::folders::shown(&path)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(body_json(response).await["error"].is_string());
}

#[tokio::test]
async fn folders_rejects_a_file_path() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("file");
    std::fs::write(&path, "").unwrap();
    let response = request_folder_path(&kotoyose_runtime::folders::shown(&path)).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(body_json(response).await["error"].is_string());
}

#[tokio::test]
async fn folders_rejects_relative_dotdot_and_unc() {
    for path in ["work", "/tmp/../x", "//srv/share", r"\\srv\share"] {
        let response = request_folder_path(path).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert!(body_json(response).await["error"].is_string(), "{path}");
    }
}

#[tokio::test]
async fn folders_requires_a_session() {
    let (access, _, app) = test_router(PathBuf::new());
    let response = app
        .oneshot(
            Request::get("/api/folders")
                .header(header::HOST, &access.host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn serves_the_mark_as_favicon_under_a_policy_that_allows_it() {
    let (access, _, app) = test_router(PathBuf::new());
    let response = app
        .oneshot(
            Request::get("/favicon.svg")
                .header(header::HOST, &access.host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/svg+xml");
    assert!(CSP.contains("img-src 'self'"));
    assert_eq!(
        to_bytes(response.into_body(), usize::MAX).await.unwrap(),
        include_str!("../../../assets/console/brand/kotoyose.svg")
    );
}

#[tokio::test]
async fn serves_console_module_without_authorization() {
    let (access, _, app) = test_router(PathBuf::new());
    let response = app
        .oneshot(
            Request::get("/js/console/components/card.js")
                .header(header::HOST, &access.host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/javascript; charset=utf-8"
    );
    assert_eq!(response.headers()[header::CONTENT_SECURITY_POLICY], CSP);
    assert_eq!(
        to_bytes(response.into_body(), usize::MAX).await.unwrap(),
        include_str!("../../../assets/console/js/components/card.js")
    );
}

#[tokio::test]
async fn status_reports_child_name() {
    let home = tempfile::tempdir().unwrap();
    let (access, _, app) = test_router(home.path().into());
    let now = Instant::now();
    let code = access.issue(now).unwrap();
    let token = access.exchange(&code, now).unwrap().unwrap();

    let response = call_api(&app, &access, &token, "/api/status", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let status = body_json(response).await;
    assert_eq!(status["enrolled"], false);
    assert!(status.get("name").unwrap().is_null());

    let record = state::Host {
        address: "host.example:9443".into(),
        fingerprint: "ab".repeat(32),
        name: "test-desktop".into(),
        host_cert_pem: String::new(),
    };
    std::fs::write(
        home.path().join("host.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    let response = call_api(&app, &access, &token, "/api/status", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let status = body_json(response).await;
    assert_eq!(status["enrolled"], true);
    assert_eq!(status["name"], "test-desktop");
}

#[tokio::test]
async fn unrestricted_api_rejects_approval_without_a_confirmation_and_unknown_offers() {
    let home = tempfile::tempdir().unwrap();
    let (access, _, app) = test_router(home.path().into());
    let now = Instant::now();
    let code = access.issue(now).unwrap();
    let token = access.exchange(&code, now).unwrap().unwrap();
    let path = "/api/provider-declarations/grok-build";
    let sha256 = "ab".repeat(32);

    for (body, expected) in [
        (
            json!({"sha256": sha256, "capability": "unrestricted"}),
            StatusCode::CONFLICT,
        ),
        (
            json!({"sha256": sha256, "capability": "unrestricted", "nonce": "unissued"}),
            StatusCode::CONFLICT,
        ),
        (
            json!({"sha256": sha256, "capability": "unrestricted", "confirm_unrestricted": true}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        assert_eq!(
            call_api(&app, &access, &token, path, Some(body))
                .await
                .status(),
            expected
        );
    }
    let response = call_api(
        &app,
        &access,
        &token,
        &format!("{path}/confirmation"),
        Some(json!({"sha256": sha256})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(!home.path().join("provider-declarations/approved").exists());
}

#[tokio::test]
async fn corrupt_policy_loads_for_repair_and_only_one_concurrent_save_commits() {
    let _serial = crate::SHARED_STATE_TESTS.lock().await;
    let home = tempfile::tempdir().unwrap();
    let raw = b"invalid policy";
    std::fs::write(home.path().join("policy.json"), raw).unwrap();
    let (access, control, app) = test_router(home.path().into());
    let now = Instant::now();
    let code = access.issue(now).unwrap();
    let token = access.exchange(&code, now).unwrap().unwrap();
    let response = call_api(&app, &access, &token, "/api/policy", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let data = body_json(response).await;
    assert_eq!(data["revision"], crate::link::fingerprint(raw));
    assert!(data["error"].is_string());
    assert_eq!(
        data["policy"],
        serde_json::to_value(Policy::default()).unwrap()
    );

    let edits = ["alpha", "beta"].map(|name| {
        json!({
            "revision": data["revision"],
            "policy": Policy { logins: vec![name.into()], ..Policy::default() },
        })
    });
    let [first, second] =
        edits.map(|edit| call_api(&app, &access, &token, "/api/policy", Some(edit)));
    let (first, second) = tokio::join!(first, second);
    let expected = match (first.status(), second.status()) {
        (StatusCode::OK, StatusCode::CONFLICT) => "alpha",
        (StatusCode::CONFLICT, StatusCode::OK) => "beta",
        statuses => panic!("unexpected save statuses: {statuses:?}"),
    };
    let data = body_json(call_api(&app, &access, &token, "/api/policy", None).await).await;
    assert!(data["error"].is_null());
    assert_eq!(data["policy"]["logins"], json!([expected]));
    let changes = *control.changes().borrow();
    assert_eq!(changes.policy, 1);
    assert!(!changes.saving_policy);
}

#[tokio::test]
async fn only_one_settings_save_commits_for_a_shared_revision() {
    let home = tempfile::tempdir().unwrap();
    let (access, control, app) = test_router(home.path().into());
    let now = Instant::now();
    let code = access.issue(now).unwrap();
    let token = access.exchange(&code, now).unwrap().unwrap();
    let data = body_json(call_api(&app, &access, &token, "/api/settings", None).await).await;
    let edits = [120, 240].map(|seconds| {
        json!({
            "revision": data["revision"], "runner_idle_seconds": seconds,
        })
    });
    let [first, second] =
        edits.map(|edit| call_api(&app, &access, &token, "/api/settings", Some(edit)));
    let (first, second) = tokio::join!(first, second);
    let expected = match (first.status(), second.status()) {
        (StatusCode::OK, StatusCode::CONFLICT) => 120,
        (StatusCode::CONFLICT, StatusCode::OK) => 240,
        statuses => panic!("unexpected save statuses: {statuses:?}"),
    };
    let idle = Duration::from_secs(expected);
    assert_eq!(state::idle(home.path()).unwrap(), idle);
    assert_eq!(control.changes().borrow().idle, Some((1, idle)));
}

#[tokio::test]
async fn router_enforces_authentication_and_update_methods() {
    let home = tempfile::tempdir().unwrap();
    let (access, _, app) = test_router(home.path().to_owned());
    let now = Instant::now();
    let code = access.issue(now).unwrap();
    let payload = json!({"code": code}).to_string();
    let send = |method: Method,
                path: &'static str,
                host: &str,
                token: Option<&str>,
                origin: Option<&str>,
                body: &str| {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, host);
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, token);
        }
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        if !body.is_empty() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        app.clone()
            .oneshot(request.body(Body::from(body.to_owned())).unwrap())
    };
    for (method, host, origin, body, expected) in [
        (
            Method::GET,
            access.host.as_str(),
            Some(access.origin.as_str()),
            payload.as_str(),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
        (
            Method::POST,
            "rebind.invalid",
            Some(access.origin.as_str()),
            payload.as_str(),
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            access.host.as_str(),
            Some("http://elsewhere.invalid"),
            payload.as_str(),
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            access.host.as_str(),
            None,
            payload.as_str(),
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            access.host.as_str(),
            Some(access.origin.as_str()),
            "",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
    ] {
        let response = send(method, "/api/session", host, None, origin, body)
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    let response = send(
        Method::POST,
        "/api/session",
        &access.host,
        None,
        Some(&access.origin),
        &payload,
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let session = body_json(response).await;
    let bearer = format!("Bearer {}", session["token"].as_str().unwrap());
    let response = send(
        Method::POST,
        "/api/session",
        &access.host,
        None,
        Some(&access.origin),
        &payload,
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    for (method, path, host, token, origin, body, expected) in [
        (
            Method::GET,
            "/",
            access.host.as_str(),
            None,
            None,
            "",
            StatusCode::OK,
        ),
        (
            Method::GET,
            "/",
            "rebind.invalid",
            None,
            None,
            "",
            StatusCode::FORBIDDEN,
        ),
        (
            Method::GET,
            "/api/status",
            &access.host,
            None,
            None,
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            Method::GET,
            "/api/status",
            &access.host,
            Some("Bearer wrong"),
            None,
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            Method::GET,
            "/api/status",
            "rebind.invalid",
            Some(bearer.as_str()),
            None,
            "",
            StatusCode::FORBIDDEN,
        ),
        (
            Method::GET,
            "/api/status",
            &access.host,
            Some(bearer.as_str()),
            None,
            "",
            StatusCode::OK,
        ),
        (
            Method::HEAD,
            "/api/status",
            &access.host,
            Some(bearer.as_str()),
            None,
            "",
            StatusCode::METHOD_NOT_ALLOWED,
        ),
        (
            Method::OPTIONS,
            "/api/settings",
            &access.host,
            None,
            None,
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            Method::POST,
            "/api/settings",
            &access.host,
            None,
            Some(access.origin.as_str()),
            "{}",
            StatusCode::UNAUTHORIZED,
        ),
        (
            Method::POST,
            "/api/settings",
            &access.host,
            Some(bearer.as_str()),
            Some("http://elsewhere.invalid"),
            "{}",
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            "/api/settings",
            &access.host,
            Some(bearer.as_str()),
            None,
            "{}",
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            "/api/settings",
            &access.host,
            Some(bearer.as_str()),
            Some(access.origin.as_str()),
            "",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            Method::GET,
            "/api/enroll",
            &access.host,
            Some(bearer.as_str()),
            None,
            "",
            StatusCode::METHOD_NOT_ALLOWED,
        ),
        (
            Method::GET,
            "/api/settings",
            &access.host,
            Some(bearer.as_str()),
            Some(access.origin.as_str()),
            r#"{"runner_idle_seconds":0}"#,
            StatusCode::OK,
        ),
    ] {
        let response = send(method.clone(), path, host, token, origin, body)
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{method} {path}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(response.headers()[header::CONTENT_SECURITY_POLICY], CSP);
        assert!(
            !response
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        );
    }
    assert!(!home.path().join("app.json").exists());
    let response = send(
        Method::POST,
        "/api/settings",
        &access.host,
        Some(&bearer),
        Some(&access.origin),
        r#"{"revision":"missing","runner_idle_seconds":0}"#,
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(state::idle(home.path()).unwrap().is_zero());

    std::fs::write(home.path().join("app.json"), r#"{"codex_cli":"system"}"#).unwrap();
    let (revision, _) = state::settings_revision(home.path());
    let body = format!(r#"{{"revision":"{revision}","runner_idle_seconds":1}}"#);
    let response = send(
        Method::POST,
        "/api/settings",
        &access.host,
        Some(&bearer),
        Some(&access.origin),
        &body,
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let settings = state::settings(home.path()).unwrap();
    assert_eq!(settings.runner_idle_seconds, 1);
    assert_eq!(settings.extra["codex_cli"], "system");
}

async fn raw_request(address: &str, message: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    stream.write_all(message.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

/// 閉じた口が、もう要求に応えないこと。
///
/// 接続そのものは成功することがある。並行する試験が fork した子は、exec するまで listener の fd を持っていて、
/// その間の接続は受け付けられないまま exec で切られる。
async fn assert_no_longer_serving(address: &str) {
    let Ok(mut stream) = tokio::net::TcpStream::connect(address).await else {
        return;
    };
    let request = format!("GET /api/status HTTP/1.1\r\nHost: {address}\r\n\r\n");
    let _ = stream.write_all(request.as_bytes()).await;
    let mut response = Vec::new();
    let _ = timeout(Duration::from_secs(10), stream.read_to_end(&mut response))
        .await
        .expect("the closed port still holds the connection");
    assert_eq!(String::from_utf8_lossy(&response), "");
}

async fn open_page(url: &str) -> (&str, String) {
    let (origin, code) = url.split_once("/#").unwrap();
    let address = origin.strip_prefix("http://").unwrap();
    let body = json!({"code": code}).to_string();
    let message = format!(
        "POST /api/session HTTP/1.1\r\nHost: {address}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let response = raw_request(address, &message).await;
    assert!(response.starts_with("HTTP/1.1 200"));
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    let session: serde_json::Value = serde_json::from_str(body).unwrap();
    (address, session["token"].as_str().unwrap().into())
}

async fn heartbeat(address: &str, token: &str) -> String {
    raw_request(
        address,
        &format!(
            "GET /api/status HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {token}\r\n\r\n"
        ),
    )
    .await
}

#[tokio::test]
async fn idle_expiry_closes_loopback_and_rotates_the_token() {
    let home = tempfile::tempdir().unwrap();
    let state = Arc::new(Control::new(|| {}));
    let (commands, _inbox) = mpsc::channel(1);
    let mut first = Server::start(home.path().to_owned(), state.clone(), commands.clone())
        .await
        .unwrap();
    let first_url = first.open().unwrap();
    let (address, first_token) = open_page(&first_url).await;
    let unused = first.open().unwrap();
    let (_, unused) = unused.split_once("/#").unwrap();
    let before_heartbeat = Instant::now();
    first
        .activity
        .send_replace(before_heartbeat - IDLE + Duration::from_secs(30));
    assert!(
        heartbeat(address, &first_token)
            .await
            .starts_with("HTTP/1.1 200")
    );
    assert!(*first.activity.borrow() >= before_heartbeat);
    first.activity.send_replace(Instant::now() - IDLE);
    timeout(Duration::from_secs(2), first.wait()).await.unwrap();
    assert_no_longer_serving(address).await;
    assert!(!first.access.accepts(&first_token));
    assert!(
        first
            .access
            .exchange(unused, Instant::now())
            .unwrap()
            .is_none()
    );

    let second = Server::start(home.path().to_owned(), state, commands)
        .await
        .unwrap();
    let second_url = second.open().unwrap();
    let (address, second_token) = open_page(&second_url).await;
    assert_ne!(first_token, second_token);
    assert!(
        heartbeat(address, &first_token)
            .await
            .starts_with("HTTP/1.1 401")
    );
    assert!(
        heartbeat(address, &second_token)
            .await
            .starts_with("HTTP/1.1 200")
    );
    let access = second.access.clone();
    second.finish().await;
    assert!(!access.accepts(&second_token));
}

#[tokio::test]
async fn desktop_opens_loopback_lazily_and_closes_on_exit() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let home = tempfile::tempdir().unwrap();
            let control = Arc::new(Control::new(|| {}));
            let (commands, inbox) = mpsc::channel(8);
            let (_stop, shutdown) = watch::channel(false);
            let (notify, mut notices) = mpsc::unbounded_channel();
            let task = tokio::task::spawn_local(crate::desktop::run(
                home.path().to_owned(),
                control.clone(),
                commands.clone(),
                inbox,
                shutdown,
                crate::desktop::Mode::Tray,
                move |event| {
                    notify.send(event).unwrap();
                },
            ));
            tokio::task::yield_now().await;
            assert!(notices.try_recv().is_err());
            assert!(!control.status().runner);

            commands.send(Command::Open("tray_menu")).await.unwrap();
            let url = match notices.recv().await.unwrap() {
                crate::desktop::Notice::Browser(url) | crate::desktop::Notice::Url(url) => url,
                crate::desktop::Notice::Error(error) => panic!("{error}"),
            };
            commands
                .send(Command::Open("duplicate_instance"))
                .await
                .unwrap();
            let other_url = match notices.recv().await.unwrap() {
                crate::desktop::Notice::Browser(url) | crate::desktop::Notice::Url(url) => url,
                crate::desktop::Notice::Error(error) => panic!("{error}"),
            };
            let logs = crate::local_log::tail(home.path()).unwrap();
            assert!(
                logs.iter()
                    .any(|line| line.ends_with("settings opened (tray_menu)"))
            );
            assert!(
                logs.iter()
                    .any(|line| line.ends_with("settings opened (duplicate_instance)"))
            );
            assert_ne!(url, other_url);
            let (address, token) = open_page(&url).await;
            let (other_address, other_token) = open_page(&other_url).await;
            assert_eq!(address, other_address);
            assert_ne!(token, other_token);
            let response = heartbeat(address, &token).await;
            assert!(response.starts_with("HTTP/1.1 200"));
            assert!(response.contains(r#""unregistered""#));
            assert!(response.contains(r#""runner_bytes":0"#));

            let (reply, result) = oneshot::channel();
            commands
                .send(Command::Action {
                    action: Action::Exit { restart: false },
                    interrupt: false,
                    reply: Some(reply),
                })
                .await
                .unwrap();
            assert!(result.await.unwrap().is_ok());
            assert!(matches!(
                task.await.unwrap().unwrap(),
                crate::desktop::Exit::Stop
            ));
            assert_no_longer_serving(address).await;
        })
        .await;
}

#[path = "login_tests.rs"]
mod login_tests;

fn write_host(home: &std::path::Path, fingerprint: &str) {
    std::fs::write(
        home.join("host.json"),
        json!({"fingerprint": fingerprint, "address": "127.0.0.1:1", "name": "host", "host_cert_pem": ""}).to_string(),
    )
    .unwrap();
}

#[tokio::test]
async fn host_mcp_auto_approve_is_read_and_written_through_settings_and_host_mcp() {
    let home = tempfile::tempdir().unwrap();
    let host_a = "aa".repeat(32);
    write_host(home.path(), &host_a);
    let (access, _, app) = test_router(home.path().into());
    let now = Instant::now();
    let code = access.issue(now).unwrap();
    let token = access.exchange(&code, now).unwrap().unwrap();

    // 既定は false。Host MCP の画面は Linux 以外でも使える。
    let data = body_json(call_api(&app, &access, &token, "/api/settings", None).await).await;
    assert_eq!(data["host_mcp_auto_approve"], false);
    let mcp = body_json(call_api(&app, &access, &token, "/api/host-mcp", None).await).await;
    assert_eq!(mcp["enabled"], true);
    assert_eq!(mcp["auto_approve"], false);

    let response = call_api(
        &app,
        &access,
        &token,
        "/api/settings",
        Some(json!({"revision": data["revision"], "runner_idle_seconds": 90, "host_mcp_auto_approve": true})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let saved = body_json(response).await;
    assert_eq!(saved["host_mcp_auto_approve"], true);
    // true にしたときの Host の fingerprint を記録する。
    let settings = state::settings(home.path()).unwrap();
    assert!(settings.host_mcp_auto_approve);
    assert_eq!(settings.host_mcp_auto_approve_host, host_a);
    let data = body_json(call_api(&app, &access, &token, "/api/settings", None).await).await;
    assert_eq!(data["host_mcp_auto_approve"], true);
    let mcp = body_json(call_api(&app, &access, &token, "/api/host-mcp", None).await).await;
    assert_eq!(mcp["auto_approve"], true);

    // 省略した保存は今の値のまま (idle だけを変える古い画面が自動許可を切らない)。
    let response = call_api(
        &app,
        &access,
        &token,
        "/api/settings",
        Some(json!({"revision": data["revision"], "runner_idle_seconds": 120})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let settings = state::settings(home.path()).unwrap();
    assert!(settings.auto_approves(&host_a));
    assert_eq!(settings.runner_idle_seconds, 120);

    let data = body_json(call_api(&app, &access, &token, "/api/settings", None).await).await;
    let response = call_api(
        &app,
        &access,
        &token,
        "/api/settings",
        Some(json!({"revision": data["revision"], "runner_idle_seconds": 120, "host_mcp_auto_approve": false})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let settings = state::settings(home.path()).unwrap();
    assert!(!settings.host_mcp_auto_approve && settings.host_mcp_auto_approve_host.is_empty());
}

#[tokio::test]
async fn saving_settings_without_idle_keeps_the_idle_value() {
    let home = tempfile::tempdir().unwrap();
    write_host(home.path(), &"aa".repeat(32));
    let (access, _, app) = test_router(home.path().into());
    let now = Instant::now();
    let code = access.issue(now).unwrap();
    let token = access.exchange(&code, now).unwrap().unwrap();
    let data = body_json(call_api(&app, &access, &token, "/api/settings", None).await).await;
    let response = call_api(
        &app,
        &access,
        &token,
        "/api/settings",
        Some(json!({"revision": data["revision"], "runner_idle_seconds": 45})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let data = body_json(call_api(&app, &access, &token, "/api/settings", None).await).await;
    assert_eq!(data["runner_idle_seconds"], 45);

    // auto-approve だけを送る保存は、idle を既定値 (600) に戻さない。
    let response = call_api(
        &app,
        &access,
        &token,
        "/api/settings",
        Some(json!({"revision": data["revision"], "host_mcp_auto_approve": true})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let saved = body_json(response).await;
    assert_eq!(saved["runner_idle_seconds"], 45);
    assert_eq!(saved["host_mcp_auto_approve"], true);
    let settings = state::settings(home.path()).unwrap();
    assert_eq!(settings.runner_idle_seconds, 45);
    assert!(settings.host_mcp_auto_approve);

    // 何も指定しない保存も、どちらの値も変えない。
    let data = body_json(call_api(&app, &access, &token, "/api/settings", None).await).await;
    let response = call_api(
        &app,
        &access,
        &token,
        "/api/settings",
        Some(json!({"revision": data["revision"]})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let settings = state::settings(home.path()).unwrap();
    assert_eq!(settings.runner_idle_seconds, 45);
    assert!(settings.host_mcp_auto_approve);
}

#[tokio::test]
async fn auto_approve_turned_on_for_one_host_is_off_for_another_and_needs_an_enrolled_host() {
    let home = tempfile::tempdir().unwrap();
    let (access, _, app) = test_router(home.path().into());
    let now = Instant::now();
    let code = access.issue(now).unwrap();
    let token = access.exchange(&code, now).unwrap().unwrap();

    // 未登録では true にできない (記録する fingerprint が無い)。
    let data = body_json(call_api(&app, &access, &token, "/api/settings", None).await).await;
    let response = call_api(
        &app,
        &access,
        &token,
        "/api/settings",
        Some(json!({"revision": data["revision"], "host_mcp_auto_approve": true})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let not_enrolled = body_json(response).await;
    assert_eq!(not_enrolled["code"], "host_not_enrolled");
    assert!(!state::settings(home.path()).unwrap().host_mcp_auto_approve);
    // 同じ 409 でも、revision の衝突は別の code と本文で見分けられる。
    let response = call_api(
        &app,
        &access,
        &token,
        "/api/settings",
        Some(json!({"revision": "stale", "host_mcp_auto_approve": true})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let conflict = body_json(response).await;
    assert_eq!(conflict["code"], "revision_conflict");
    assert_eq!(conflict["error"], state::Conflict.to_string());
    assert_ne!(conflict["code"], not_enrolled["code"]);
    assert_ne!(conflict["error"], not_enrolled["error"]);

    // Host A で ON。
    let (host_a, host_b) = ("aa".repeat(32), "bb".repeat(32));
    write_host(home.path(), &host_a);
    let data = body_json(call_api(&app, &access, &token, "/api/settings", None).await).await;
    let response = call_api(
        &app,
        &access,
        &token,
        "/api/settings",
        Some(json!({"revision": data["revision"], "host_mcp_auto_approve": true})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mcp = body_json(call_api(&app, &access, &token, "/api/host-mcp", None).await).await;
    assert_eq!(mcp["auto_approve"], true);

    // Host B に登録し直すと、画面も turn の判定も「自動許可は無効」になる。
    write_host(home.path(), &host_b);
    let data = body_json(call_api(&app, &access, &token, "/api/settings", None).await).await;
    assert_eq!(data["host_mcp_auto_approve"], false);
    let mcp = body_json(call_api(&app, &access, &token, "/api/host-mcp", None).await).await;
    assert_eq!(mcp["auto_approve"], false);
    let settings = state::settings(home.path()).unwrap();
    assert!(settings.host_mcp_auto_approve, "the flag itself is kept");
    assert!(!settings.auto_approves(&host_b));
    let docs = json!({
        "name": "docs",
        "version": crate::host_mcp::version("docs", "https://docs.example.com", &[]),
        "description": "",
        "origin": "https://docs.example.com",
        "header_names": [],
        "tools": [],
        "all_tools": true,
    });
    crate::host_mcp::store_catalog(home.path(), &host_b, &json!({"offers": [docs]})).unwrap();
    let decision =
        crate::host_mcp::partition(home.path(), &host_b, &settings, &["docs".to_owned()]);
    assert!(decision.allowed.is_empty());
    assert_eq!(
        decision.refused,
        [("docs".to_owned(), crate::host_mcp::Refusal::NotApproved)]
    );

    // Host B で改めて ON にすると、B の fingerprint を記録して効く。
    let response = call_api(
        &app,
        &access,
        &token,
        "/api/settings",
        Some(json!({"revision": data["revision"], "host_mcp_auto_approve": true})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let settings = state::settings(home.path()).unwrap();
    assert_eq!(settings.host_mcp_auto_approve_host, host_b);
    assert_eq!(
        crate::host_mcp::partition(home.path(), &host_b, &settings, &["docs".to_owned()]).allowed,
        ["docs".to_owned()]
    );
}

#[tokio::test]
async fn host_mcp_lists_the_new_catalog_shape_for_the_enrolled_host() {
    let home = tempfile::tempdir().unwrap();
    let fingerprint = "ab".repeat(32);
    std::fs::write(
        home.path().join("host.json"),
        json!({"fingerprint": fingerprint, "address": "127.0.0.1:1", "name": "host", "host_cert_pem": ""}).to_string(),
    )
    .unwrap();
    let origin = "https://docs.example.com";
    let headers = vec!["Authorization".to_owned()];
    crate::host_mcp::store_catalog(
        home.path(),
        &fingerprint,
        &json!({"offers": [{
            "name": "docs",
            "version": crate::host_mcp::version("docs", origin, &headers),
            "description": "",
            "origin": origin,
            "header_names": headers,
            "tools": [],
            "all_tools": true,
        }]}),
    )
    .unwrap();
    let (access, _, app) = test_router(home.path().into());
    let now = Instant::now();
    let code = access.issue(now).unwrap();
    let token = access.exchange(&code, now).unwrap().unwrap();
    let mcp = body_json(call_api(&app, &access, &token, "/api/host-mcp", None).await).await;
    assert_eq!(mcp["catalog"]["fingerprint"], fingerprint);
    assert_eq!(mcp["catalog"]["offers"][0]["origin"], origin);
    assert_eq!(
        mcp["catalog"]["offers"][0]["header_names"],
        json!(["Authorization"])
    );
    // 承認は名前 + version。version が合うものだけ保存できる。
    let version = mcp["catalog"]["offers"][0]["version"].clone();
    let response = call_api(
        &app,
        &access,
        &token,
        "/api/host-mcp",
        Some(json!({"fingerprint": fingerprint, "name": "docs", "version": version, "approve": true})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mcp = body_json(call_api(&app, &access, &token, "/api/host-mcp", None).await).await;
    assert_eq!(mcp["approved"]["docs"], version);
    let response = call_api(
        &app,
        &access,
        &token,
        "/api/host-mcp",
        Some(json!({"fingerprint": fingerprint, "name": "docs", "version": "cd".repeat(32), "approve": true})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn enroll_saves_host_mcp_auto_approve_only_after_a_successful_enrollment() {
    use crate::desktop::{ActionError, Request as Desktop};
    let new_host = "cc".repeat(32);
    for outcome in [Ok("enrolled".to_owned()), Err("bad code".to_owned())] {
        let home = tempfile::tempdir().unwrap();
        let access = Arc::new(Access::new(43210));
        let state = Arc::new(Control::new(|| {}));
        let (commands, mut inbox) = mpsc::channel(1);
        let (activity, _requests) = watch::channel(Instant::now());
        let app = router(Web {
            home: home.path().into(),
            state,
            commands,
            access: access.clone(),
            activity,
            confirmations: Arc::default(),
            logins: Arc::default(),
        });
        let answering = outcome.clone();
        let host_path = home.path().to_path_buf();
        let host_to_write = new_host.clone();
        let desktop = tokio::spawn(async move {
            if let Some(Desktop::Action {
                reply: Some(reply), ..
            }) = inbox.recv().await
            {
                // 登録に成功したときだけ、登録先の Host (host.json) ができる。
                if answering.is_ok() {
                    write_host(&host_path, &host_to_write);
                }
                let _ = reply.send(answering.map_err(ActionError::Failed));
            }
        });
        let now = Instant::now();
        let code = access.issue(now).unwrap();
        let token = access.exchange(&code, now).unwrap().unwrap();
        let response = call_api(
            &app,
            &access,
            &token,
            "/api/enroll",
            Some(json!({"code": "abc", "name": "child", "host_mcp_auto_approve": true})),
        )
        .await;
        desktop.await.unwrap();
        match outcome {
            Ok(_) => {
                assert_eq!(response.status(), StatusCode::OK);
                let body = body_json(response).await;
                assert_eq!(body["message"], "enrolled");
                assert_eq!(body["host_mcp_auto_approve"], true);
                assert_eq!(body["host_mcp_auto_approve_saved"], true);
                // 登録先の Host の fingerprint を記録する。
                let settings = state::settings(home.path()).unwrap();
                assert!(settings.auto_approves(&new_host));
                assert_eq!(settings.host_mcp_auto_approve_host, new_host);
            }
            Err(_) => {
                assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
                assert!(!state::settings(home.path()).unwrap().host_mcp_auto_approve);
            }
        }
    }
}
