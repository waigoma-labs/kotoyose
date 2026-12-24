//! 管理 API、送る条件、本文、失敗の扱い。時計は tokio の停止した時計を試験内で進める。push サービスへは送らない。

use super::{PushRequest, PushTransport};
use crate::turns::{LiveTurn, TurnMeta};
use crate::{AdminAuthConfig, AppState, build_router};
use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use http_body_util::BodyExt;
use kotoyose_domain::{ConfigV2, TurnEvent};
use kotoyose_runtime::TurnApprovals;
use kotoyose_storage::{InteractionRecord, SecretStore, StoragePool};
use ring::{aead, agreement, hkdf};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tower::ServiceExt;

// RFC 8291 の付録の受け手側の鍵。
const UA_PRIVATE: &str = "q1dXpw3UpT5VOmu_cf_v6ih07Aems3njxI-JWgLcM94";
const UA_PUBLIC: &str =
    "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
const PROMPT: &str = "Please rotate the production database password";

#[derive(Default)]
struct Outbox {
    sent: Mutex<Vec<PushRequest>>,
    /// 次に返す status。空なら 201。
    answers: Mutex<VecDeque<Result<u16, String>>>,
    delay: Mutex<Duration>,
    running: AtomicUsize,
    most_at_once: AtomicUsize,
}

#[async_trait]
impl PushTransport for Outbox {
    async fn post(&self, request: PushRequest) -> Result<u16, String> {
        self.sent.lock().unwrap().push(request);
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most_at_once.fetch_max(running, Ordering::SeqCst);
        let delay = *self.delay.lock().unwrap();
        // 打ち切られた送信も、数からは外す。
        struct Leave<'a>(&'a AtomicUsize);
        impl Drop for Leave<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let _leave = Leave(&self.running);
        tokio::time::sleep(delay).await;
        self.answers.lock().unwrap().pop_front().unwrap_or(Ok(201))
    }
}

struct Host {
    state: Arc<AppState>,
    router: Router,
    outbox: Arc<Outbox>,
    dir: tempfile::TempDir,
}

fn host() -> Host {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::with_commands_dir(
        ConfigV2::default(),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("owner", Some("secret".into())),
        Some(SecretStore::new(dir.path().join("secrets.json"), [7; 32])),
        HashMap::new(),
        dir.path().join("commands"),
    );
    state.push.set_key_path(dir.path().join("vapid.key"));
    let outbox = Arc::new(Outbox::default());
    state.push.set_transport(outbox.clone());
    let router = build_router(state.clone());
    Host {
        state,
        router,
        outbox,
        dir,
    }
}

fn endpoint(name: &str) -> String {
    format!("https://fcm.googleapis.com/fcm/send/{name}")
}

fn subscription(name: &str) -> Value {
    json!({"endpoint": endpoint(name), "expirationTime": null,
           "keys": {"p256dh": UA_PUBLIC, "auth": AUTH}})
}

impl Host {
    async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> (StatusCode, String) {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let body = match body {
            Some(body) => {
                request = request.header("content-type", "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let response = self
            .router
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// 管理者として、Console が付けるヘッダーで呼ぶ。
    async fn admin(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let basic = format!("Basic {}", STANDARD.encode("owner:secret"));
        let (status, text) = self
            .call(
                method,
                path,
                body,
                &[
                    ("authorization", &basic),
                    ("x-kotoyose-admin", "1"),
                    ("host", "kotoyose.test"),
                    ("origin", "http://kotoyose.test"),
                    (
                        "user-agent",
                        "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1",
                    ),
                ],
            )
            .await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn subscribe(&self, name: &str) -> String {
        let (status, body) = self
            .admin(
                "POST",
                "/admin/push/subscriptions",
                Some(subscription(name)),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["id"].as_str().unwrap().to_owned()
    }

    async fn ids(&self) -> Vec<String> {
        let (_, body) = self.admin("GET", "/admin/push/subscriptions", None).await;
        body["subscriptions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect()
    }

    /// 送られた通知の (本文を復号した JSON, ヘッダー)。
    fn sent(&self) -> Vec<(Value, HashMap<&'static str, String>)> {
        self.outbox
            .sent
            .lock()
            .unwrap()
            .iter()
            .map(|request| {
                (
                    decrypt(&request.body),
                    request.headers.iter().cloned().collect(),
                )
            })
            .collect()
    }

    fn payloads(&self) -> Vec<Value> {
        self.sent()
            .into_iter()
            .map(|(payload, _)| payload)
            .collect()
    }

    /// 会話の turn を 1 つ始める。返した送り口に流したイベントが turn の進みになる。
    async fn turn(&self, key: &str) -> Turn {
        self.turn_with(key, "admin", false, json!({})).await
    }

    async fn turn_with(&self, key: &str, owner: &str, child: bool, metadata: Value) -> Turn {
        let interaction_id = self
            .state
            .sessions
            .record_received(InteractionRecord {
                conversation_key: Some(key.into()),
                api_key_name: Some(owner.into()),
                model: "m".into(),
                prompt: PROMPT.into(),
                metadata,
                ..Default::default()
            })
            .await
            .unwrap();
        let (events, mut receiver) = mpsc::unbounded_channel::<TurnEvent>();
        let lease = self.state.turns.reserve(owner, key).unwrap();
        let live = self.state.turns.start_reserved(
            TurnMeta {
                owner: owner.into(),
                conversation_key: key.into(),
                interaction_id,
                model: "m".into(),
                request_id: format!("request-{interaction_id}"),
                context_breakdown: None,
                requested_pool: None,
                origin_child: child,
                turn_settings: None,
                turn_origin: None,
                wake_notices: None,
                queued: None,
                attached_files: None,
            },
            lease,
            move |_cancel, _| {
                Box::pin(async_stream::stream! {
                    while let Some(event) = receiver.recv().await {
                        yield event;
                    }
                })
            },
        );
        Turn {
            live,
            events,
            interaction_id,
        }
    }

    async fn complete(&self, turn: &Turn) {
        self.state
            .sessions
            .record_completed(turn.interaction_id, "the reply text", None, None)
            .await
            .unwrap();
        turn.events
            .send(TurnEvent::Done {
                runtime_session_id: None,
                finish_reason: "stop".into(),
            })
            .unwrap();
        turn.live.wait_terminal().await;
    }

    async fn fail(&self, turn: &Turn, reason: &str) {
        self.state
            .sessions
            .record_failed(turn.interaction_id, reason)
            .await
            .unwrap();
        turn.events
            .send(TurnEvent::Error {
                code: "failed".into(),
                message: reason.into(),
                retryable: false,
            })
            .unwrap();
        turn.live.wait_terminal().await;
    }

    /// 承認 (または質問) を 1 件待たせる。返した値を落とすと解決する。
    async fn ask(&self, turn: &Turn, question: bool) -> Box<dyn std::any::Any> {
        let approvals = TurnApprovals::new(self.state.approvals.clone(), "admin");
        let (mut request, pending) = approvals
            .request("tool", "Run rm -rf /tmp/secret-build", "execute")
            .unwrap();
        if question && let TurnEvent::PermissionRequest { questions, .. } = &mut request {
            *questions = Some(vec![
                serde_json::from_value(json!({
                    "id": "q1", "question": "Which secret?",
                }))
                .unwrap(),
            ]);
        }
        turn.events.send(request).unwrap();
        settle().await;
        Box::new(pending)
    }
}

struct Turn {
    live: Arc<LiveTurn>,
    events: mpsc::UnboundedSender<TurnEvent>,
    interaction_id: i64,
}

/// 別の task がイベントを処理し終えるのを待つ (時計は進めない程度)。
async fn settle() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

async fn pass(seconds: u64) {
    tokio::time::sleep(Duration::from_secs(seconds)).await;
}

struct Length(usize);

impl hkdf::KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

fn expand(prk: &hkdf::Prk, info: &[&[u8]], length: usize) -> Vec<u8> {
    let mut out = vec![0; length];
    prk.expand(info, Length(length))
        .unwrap()
        .fill(&mut out)
        .unwrap();
    out
}

/// 受け手 (ブラウザ) 側の復号。
fn decrypt(body: &[u8]) -> Value {
    let private = URL_SAFE_NO_PAD.decode(UA_PRIVATE).unwrap();
    #[allow(deprecated)]
    let rng = ring::test::rand::FixedSliceRandom { bytes: &private };
    let key = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng).unwrap();
    let public = key.compute_public_key().unwrap();
    assert_eq!(URL_SAFE_NO_PAD.encode(&public), UA_PUBLIC);
    let (salt, rest) = body.split_at(16);
    let (sender, sealed) = rest[5..].split_at(usize::from(rest[4]));
    let auth = URL_SAFE_NO_PAD.decode(AUTH).unwrap();
    let ikm = agreement::agree_ephemeral(
        key,
        &agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, sender),
        |shared| {
            let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &auth).extract(shared);
            expand(&prk, &[b"WebPush: info\0", public.as_ref(), sender], 32)
        },
    )
    .unwrap();
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(&ikm);
    let cek = expand(&prk, &[b"Content-Encoding: aes128gcm\0"], 16);
    let nonce = expand(&prk, &[b"Content-Encoding: nonce\0"], 12);
    let mut data = sealed.to_vec();
    let plain = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, &cek).unwrap())
        .open_in_place(
            aead::Nonce::try_assume_unique_for_key(&nonce).unwrap(),
            aead::Aad::empty(),
            &mut data,
        )
        .unwrap();
    assert_eq!(plain.last(), Some(&2));
    serde_json::from_slice(&plain[..plain.len() - 1]).unwrap()
}

// ---- 管理 API ----

#[tokio::test]
async fn the_api_needs_the_administrator_and_writes_need_csrf() {
    let host = host();
    let routes = [
        ("GET", "/admin/push/key"),
        ("GET", "/admin/push/subscriptions"),
        ("POST", "/admin/push/subscriptions"),
        ("DELETE", "/admin/push/subscriptions/abc"),
        ("POST", "/admin/push/subscriptions/abc/test"),
    ];
    let basic = format!("Basic {}", STANDARD.encode("owner:secret"));
    for (method, path) in routes {
        let body = || (method == "POST").then(|| subscription("csrf"));
        let (status, _) = host.call(method, path, body(), &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        if method == "GET" {
            continue;
        }
        for headers in [
            vec![("authorization", basic.as_str())],
            vec![
                ("authorization", basic.as_str()),
                ("x-kotoyose-admin", "1"),
                ("host", "kotoyose.test"),
                ("origin", "https://evil.example"),
            ],
        ] {
            let (status, _) = host.call(method, path, body(), &headers).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        }
    }
    assert!(host.ids().await.is_empty());
}

#[tokio::test]
async fn the_key_is_made_once_kept_private_and_never_shown() {
    let host = host();
    let path = host.dir.path().join("vapid.key");
    assert!(!path.exists(), "the key is made on first use");
    let (status, first) = host.admin("GET", "/admin/push/key", None).await;
    assert_eq!(status, StatusCode::OK);
    let (_, again) = host.admin("GET", "/admin/push/key", None).await;
    assert_eq!(first, again);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    // 再起動しても同じ鍵を使う。
    let restarted = self::host();
    restarted.state.push.set_key_path(path.clone());
    let (_, reused) = restarted.admin("GET", "/admin/push/key", None).await;
    assert_eq!(first, reused);

    let stored = std::fs::read_to_string(&path).unwrap();
    let private = stored.trim();
    assert!(private.len() > 100);
    host.subscribe("a").await;
    for route in [
        "/admin/push/key",
        "/admin/push/subscriptions",
        "/admin/secrets",
        "/admin/config",
    ] {
        let (status, body) = host.admin("GET", route, None).await;
        assert_eq!(status, StatusCode::OK, "{route}");
        let body = body.to_string();
        assert!(!body.contains(private), "{route}");
        assert!(!body.to_lowercase().contains("vapid"), "{route}");
    }
}

#[tokio::test]
async fn subscriptions_are_one_per_device_listed_without_their_keys_and_capped() {
    let host = host();
    let id = host.subscribe("a").await;
    assert_eq!(host.subscribe("a").await, id, "the same device overwrites");
    let (_, listed) = host.admin("GET", "/admin/push/subscriptions", None).await;
    let rows = listed["subscriptions"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let mut fields: Vec<_> = rows[0].as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(fields, ["created_at", "device", "id", "last_success_at"]);
    assert_eq!(rows[0]["device"], "Safari on iPhone");
    let text = listed.to_string();
    for secret in [endpoint("a").as_str(), UA_PUBLIC, AUTH] {
        assert!(!text.contains(secret));
    }

    for (label, body) in [
        (
            "internal",
            json!({"endpoint": "https://127.0.0.1/x", "keys": {"p256dh": UA_PUBLIC, "auth": AUTH}}),
        ),
        (
            "look alike",
            json!({"endpoint": "https://fcm.googleapis.com.evil.example/x", "keys": {"p256dh": UA_PUBLIC, "auth": AUTH}}),
        ),
        (
            "bad key",
            json!({"endpoint": endpoint("k"), "keys": {"p256dh": "AAAA", "auth": AUTH}}),
        ),
        (
            "bad auth",
            json!({"endpoint": endpoint("k"), "keys": {"p256dh": UA_PUBLIC, "auth": "!!"}}),
        ),
    ] {
        let (status, body) = host
            .admin("POST", "/admin/push/subscriptions", Some(body))
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{label}: {body}");
    }

    for n in 1..20 {
        host.subscribe(&format!("d{n}")).await;
    }
    let (status, body) = host
        .admin(
            "POST",
            "/admin/push/subscriptions",
            Some(subscription("one-more")),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    let path = format!("/admin/push/subscriptions/{id}");
    let (status, body) = host.admin("DELETE", &path, None).await;
    assert_eq!(
        (status, body["deleted"].clone()),
        (StatusCode::OK, json!(true))
    );
    let (status, body) = host.admin("DELETE", &path, None).await;
    assert_eq!(
        (status, body["deleted"].clone()),
        (StatusCode::OK, json!(false))
    );
    assert_eq!(host.ids().await.len(), 19);
}

#[tokio::test(start_paused = true)]
async fn a_test_notification_goes_to_that_device_only() {
    let host = host();
    let id = host.subscribe("a").await;
    host.subscribe("b").await;
    let path = format!("/admin/push/subscriptions/{id}/test");
    let (status, body) = host.admin("POST", &path, None).await;
    assert_eq!(
        (status, body["sent"].clone()),
        (StatusCode::OK, json!(true)),
        "{body}"
    );
    let sent = host.outbox.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].url, endpoint("a"));
    let (payload, headers) = host.sent().remove(0);
    assert_eq!(payload, json!({"kind": "test", "tag": payload["tag"]}));
    assert_eq!(headers["Content-Encoding"], "aes128gcm");
    assert_eq!(headers["TTL"], "600");
    assert!(headers["Authorization"].starts_with("vapid t="));
    let (_, listed) = host.admin("GET", "/admin/push/subscriptions", None).await;
    assert!(listed["subscriptions"][0]["last_success_at"].is_string());

    host.outbox.answers.lock().unwrap().push_back(Ok(403));
    let (status, _) = host.admin("POST", &path, None).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    host.outbox.answers.lock().unwrap().push_back(Ok(410));
    let (status, _) = host.admin("POST", &path, None).await;
    assert_eq!(status, StatusCode::GONE);
    assert_eq!(host.ids().await.len(), 1);
    let (status, _) = host.admin("POST", &path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ---- 送る条件と本文 ----

#[tokio::test(start_paused = true)]
async fn an_approval_still_waiting_after_five_seconds_is_sent_once() {
    for (question, kind) in [(false, "approval"), (true, "question")] {
        let host = host();
        host.subscribe("a").await;
        let turn = host.turn("chat:a").await;
        let _pending = host.ask(&turn, question).await;
        pass(4).await;
        assert!(host.sent().is_empty(), "not before five seconds");
        pass(2).await;
        let sent = host.sent();
        assert_eq!(sent.len(), 1, "{kind}");
        let (payload, headers) = &sent[0];
        assert_eq!(payload["kind"], kind);
        assert_eq!(payload["conversation_key"], "chat:a");
        assert_eq!(headers["TTL"], "600");
        assert_eq!(headers["Urgency"], "high");
        assert_eq!(headers["Topic"], payload["tag"].as_str().unwrap());
        assert!(headers["Topic"].len() <= 32);
        pass(60).await;
        assert_eq!(host.sent().len(), 1, "only once");
    }
}

#[tokio::test(start_paused = true)]
async fn an_approval_answered_within_five_seconds_is_not_sent() {
    let host = host();
    host.subscribe("a").await;
    let turn = host.turn("chat:a").await;
    let pending = host.ask(&turn, false).await;
    pass(3).await;
    drop(pending);
    pass(30).await;
    assert!(host.sent().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_request_that_moves_to_the_next_turn_is_still_sent_exactly_once() {
    // 子の承認は、待ったまま親の次の turn に映し直される (delegation/mirror.rs)。
    for first_turn_lasts in [6, 1] {
        let host = host();
        host.subscribe("a").await;
        let approvals = TurnApprovals::new(host.state.approvals.clone(), "admin");
        let (request, _pending) = approvals.request("tool", "Run", "execute").unwrap();
        let first = host.turn("chat:a").await;
        assert!(first.live.inject(request.clone()));
        pass(first_turn_lasts).await;
        host.complete(&first).await;
        host.state
            .sessions
            .mark_seen("admin", "chat:a", first.interaction_id)
            .await
            .unwrap();
        let second = host.turn("chat:a").await;
        assert!(second.live.inject(request));
        pass(30).await;
        let kinds: Vec<_> = host
            .payloads()
            .iter()
            .map(|payload| payload["kind"].clone())
            .collect();
        assert_eq!(kinds, ["approval"], "first turn lasted {first_turn_lasts}s");
    }
}

#[tokio::test(start_paused = true)]
async fn an_unread_end_is_sent_after_ten_seconds() {
    for (failed, kind) in [(false, "completed"), (true, "failed")] {
        let host = host();
        host.subscribe("a").await;
        let turn = host.turn("chat:a").await;
        if failed {
            host.fail(&turn, "the tool said: api token expired").await;
        } else {
            host.complete(&turn).await;
        }
        pass(9).await;
        assert!(host.sent().is_empty(), "not before ten seconds");
        pass(2).await;
        let sent = host.sent();
        assert_eq!(sent.len(), 1, "{kind}");
        assert_eq!(sent[0].0["kind"], kind);
        assert_eq!(sent[0].1["TTL"], "86400");
        assert_eq!(sent[0].1["Urgency"], "normal");
        pass(120).await;
        assert_eq!(host.sent().len(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn what_attention_does_not_count_is_not_sent() {
    let host = host();
    host.subscribe("a").await;
    // 画面で読んだ返答。
    let seen = host.turn("chat:seen").await;
    host.complete(&seen).await;
    pass(3).await;
    host.state
        .sessions
        .mark_seen("admin", "chat:seen", seen.interaction_id)
        .await
        .unwrap();
    // 利用者が止めた turn。
    let stopped = host.turn("chat:stopped").await;
    host.fail(&stopped, kotoyose_storage::CANCELLED_REASON)
        .await;
    // 委譲の子。
    let child = host
        .turn_with(
            "chat:child",
            "admin",
            true,
            json!({"agent_origin": "subagent"}),
        )
        .await;
    let _child = host.ask(&child, false).await;
    host.complete(&child).await;
    let subagent = host
        .turn_with(
            "chat:subagent",
            "admin",
            false,
            json!({"is_subagent": true}),
        )
        .await;
    host.complete(&subagent).await;
    // API キーの呼び出し。
    let client = host
        .turn_with("chat:client", "api-client", false, json!({}))
        .await;
    host.complete(&client).await;
    pass(60).await;
    assert_eq!(host.payloads(), Vec::<Value>::new());
}

#[tokio::test(start_paused = true)]
async fn without_a_subscription_nothing_is_scheduled_and_old_items_are_never_sent() {
    let host = host();
    let ended = host.turn("chat:ended").await;
    host.complete(&ended).await;
    let waiting = host.turn("chat:waiting").await;
    let _pending = host.ask(&waiting, false).await;
    // タイマーが動いていれば、この後で登録した端末へ届いてしまう。
    pass(1).await;
    host.subscribe("late").await;
    pass(120).await;
    assert!(host.sent().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_body_names_the_conversation_only_by_a_real_title() {
    let host = host();
    host.subscribe("a").await;
    // 題名が無い会話は、依頼の文が一覧の題名になる。通知には出さない。
    let untitled = host.turn("chat:untitled").await;
    let _a = host.ask(&untitled, false).await;
    pass(6).await;
    // 利用者や agent が付けた題名は出す。
    let titled = host.turn("chat:titled").await;
    host.state
        .sessions
        .set_session_title("chat:titled", Some("Release checklist"))
        .await
        .unwrap();
    host.complete(&titled).await;
    pass(11).await;
    // 取り込んだ題名が依頼の文の切り出しなら出さない。
    let cut = host
        .turn_with(
            "chat:cut",
            "admin",
            false,
            json!({"session_title": "Please rotate the prod…"}),
        )
        .await;
    host.complete(&cut).await;
    pass(11).await;

    let payloads = host.payloads();
    assert_eq!(payloads.len(), 3, "{payloads:?}");
    assert_eq!(payloads[0].get("conversation_title"), None);
    assert_eq!(payloads[1]["conversation_title"], "Release checklist");
    assert_eq!(payloads[2].get("conversation_title"), None);
    for payload in &payloads {
        let text = payload.to_string();
        for quoted in ["rotate the prod", "rm -rf", "reply text", "api token"] {
            assert!(!text.contains(quoted), "{text}");
        }
        let mut fields: Vec<_> = payload.as_object().unwrap().keys().cloned().collect();
        fields.retain(|field| field != "conversation_title");
        fields.sort();
        assert_eq!(fields, ["conversation_key", "kind", "tag"]);
    }
    assert_ne!(payloads[0]["tag"], payloads[1]["tag"]);
}

// ---- 失敗の扱い ----

#[tokio::test(start_paused = true)]
async fn gone_subscriptions_are_removed_and_busy_services_are_retried_twice() {
    // (応答の並び, 送信の回数, 残るか)
    type Case = (&'static [Result<u16, &'static str>], usize, bool);
    let cases: [Case; 6] = [
        (&[Ok(404)], 1, false),
        (&[Ok(410)], 1, false),
        (&[Ok(429), Ok(503), Ok(500), Ok(201)], 3, true),
        (&[Ok(500), Ok(201)], 2, true),
        (&[Ok(400)], 1, true),
        (&[Err("connection refused")], 1, true),
    ];
    for (answers, calls, kept) in cases {
        let host = host();
        host.subscribe("a").await;
        host.outbox
            .answers
            .lock()
            .unwrap()
            .extend(answers.iter().map(|answer| answer.map_err(str::to_owned)));
        let turn = host.turn("chat:a").await;
        host.complete(&turn).await;
        pass(60).await;
        assert_eq!(host.sent().len(), calls, "{answers:?}");
        assert_eq!(host.ids().await.len(), usize::from(kept), "{answers:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_slow_service_is_given_up_after_ten_seconds_and_four_send_at_once() {
    let host = host();
    for n in 0..9 {
        host.subscribe(&format!("d{n}")).await;
    }
    *host.outbox.delay.lock().unwrap() = Duration::from_secs(3600);
    let turn = host.turn("chat:a").await;
    host.complete(&turn).await;
    pass(11).await;
    assert_eq!(host.sent().len(), 4);
    pass(10).await;
    assert_eq!(host.sent().len(), 8);
    pass(10).await;
    assert_eq!(host.sent().len(), 9);
    pass(10).await;
    assert_eq!(host.outbox.most_at_once.load(Ordering::SeqCst), 4);
    assert_eq!(host.outbox.running.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn publishing_a_turn_never_waits_for_the_push_service() {
    let host = host();
    host.subscribe("a").await;
    *host.outbox.delay.lock().unwrap() = Duration::from_secs(3600);
    let turn = host.turn("chat:a").await;
    let started = tokio::time::Instant::now();
    host.complete(&turn).await;
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn subscriptions_saved_by_an_earlier_run_are_counted_at_start() {
    let store = kotoyose_storage::PushSubscriptionStore::new(StoragePool::memory());
    store
        .register(kotoyose_storage::NewPushSubscription {
            id: "saved".into(),
            endpoint: endpoint("saved"),
            p256dh: UA_PUBLIC.into(),
            auth: AUTH.into(),
            device: "Phone".into(),
        })
        .await
        .unwrap();
    let push = super::Push::new(store);
    assert!(!push.has_subscribers());
    push.load().await;
    assert!(push.has_subscribers());
}
