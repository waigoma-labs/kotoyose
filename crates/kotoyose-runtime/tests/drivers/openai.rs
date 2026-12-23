use super::common::*;
use kotoyose_domain::{AuthConfig, RateSource};
use kotoyose_runtime::{
    AgentDriver, OpenAiDriver, RateLimitSink, RateLimitSnapshot, RuntimeError, TurnEvent,
};
use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

async fn server(
    status: u16,
    expected_key: Option<&str>,
    body: &str,
) -> (String, tokio::task::JoinHandle<()>) {
    server_with(status, expected_key, body, "").await
}
/// `extra` は応答に足すヘッダー行 (各行 `\r\n` 終わり)。
async fn server_with(
    status: u16,
    expected_key: Option<&str>,
    body: &str,
    extra: &str,
) -> (String, tokio::task::JoinHandle<()>) {
    let extra = extra.to_owned();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let key = expected_key.map(str::to_owned);
    let body = body.to_owned();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buf = [0; 1024];
        let header_end = loop {
            let n = socket.read(&mut buf).await.unwrap();
            assert!(n > 0);
            request.extend_from_slice(&buf[..n]);
            if let Some(i) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
        };
        let headers = String::from_utf8(request[..header_end].to_vec())
            .unwrap()
            .to_ascii_lowercase();
        assert!(headers.starts_with("post /v1/chat/completions "));
        match key {
            Some(key) => {
                assert!(headers.contains(&format!("authorization: bearer {}", key.to_lowercase())))
            }
            None => assert!(!headers.contains("authorization:")),
        }
        let length: usize = headers
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        while request.len() < header_end + length {
            let n = socket.read(&mut buf).await.unwrap();
            assert!(n > 0);
            request.extend_from_slice(&buf[..n]);
        }
        let v: serde_json::Value = serde_json::from_slice(&request[header_end..]).unwrap();
        assert_eq!(v["stream"], true);
        assert_eq!(v["model"], "test-model");
        socket.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Type: text/event-stream\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",body.len()).as_bytes()).await.unwrap();
        // UTF-8 と data 行がネットワーク境界を跨ぐケース。
        for chunk in body.as_bytes().chunks(7) {
            socket.write_all(chunk).await.unwrap();
            tokio::task::yield_now().await;
        }
    });
    (format!("http://{addr}/v1"), task)
}
#[tokio::test]
async fn bearer_stream_and_usage() {
    let (url,task)=server(200,Some("secret"),"data: {\"choices\":[{\"delta\":{\"content\":\"日本語\"}}]}\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\" world\"},\"finish_reason\":\"length\"}]}\n\ndata: {\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":4}}\n\ndata: [DONE]\n\n").await;
    let mut req = request();
    req.resolved_secret = Some("secret".into());
    let driver = OpenAiDriver::new(AuthConfig::ApiKey {
        secret: None,
        env: None,
        base_url: Some(url),
        keys: None,
    });
    let events = collect(driver.run_turn(req).await.unwrap(), None).await;
    success(&events, None);
    assert!(events.contains(&TurnEvent::TextDelta {
        text: "日本語".into(),
        block: None
    }));
    assert!(events.iter().any(|e| matches!(
        e,
        TurnEvent::Usage {
            prompt_tokens: 3,
            input_includes_cache: true,
            cache_read_unknown: true,
            completion_tokens: 4,
            context_tokens: None,
            context_window: None,
            ..
        }
    )));
    assert!(
        events
            .iter()
            .any(|e| matches!(e,TurnEvent::Done{finish_reason,..} if finish_reason=="length"))
    );
    task.await.unwrap();
}
#[tokio::test]
async fn local_without_key_and_stream_error() {
    let (url, task) = server(
        200,
        None,
        "data: {\"error\":{\"message\":\"private provider error\"}}\n\n",
    )
    .await;
    let driver = OpenAiDriver::new(AuthConfig::LocalLlm { base_url: url });
    let events = collect(driver.run_turn(request()).await.unwrap(), None).await;
    assert!(matches!(events.last(), Some(TurnEvent::Error { .. })));
    task.await.unwrap();
}
#[tokio::test]
async fn http_status_is_typed() {
    for (status, code) in [(401, "auth"), (429, "capacity"), (500, "provider")] {
        let (url, task) = server(status, None, "").await;
        let result = OpenAiDriver::new(AuthConfig::LocalLlm { base_url: url })
            .run_turn(request())
            .await;
        assert!(matches!(
            (&result, code),
            (Err(RuntimeError::AuthenticationFailed), "auth")
                | (Err(RuntimeError::RateLimited { .. }), "capacity")
                | (Err(RuntimeError::ProviderError(_)), "provider")
        ));
        task.await.unwrap();
    }
}
#[tokio::test]
async fn provider_error_carries_the_reason_from_the_body() {
    for (status, body, expected) in [
        (500, "upstream broke", "HTTP 500: upstream broke"),
        (500, "", "HTTP 500"),
    ] {
        let (url, task) = server(status, None, body).await;
        let result = OpenAiDriver::new(AuthConfig::LocalLlm { base_url: url })
            .run_turn(request())
            .await;
        match result {
            Err(RuntimeError::ProviderError(message)) => assert_eq!(message, expected),
            _ => panic!("expected a provider error for {status}"),
        }
        task.await.unwrap();
    }
}
#[tokio::test]
async fn not_found_and_gone_mark_the_model_unavailable() {
    for (status, body, expected) in [
        (
            404,
            r#"{"error":{"message":"model not served"}}"#,
            Some("model not served"),
        ),
        (
            410,
            r#"{"title":"Gone","detail":"end of life"}"#,
            Some("end of life"),
        ),
        (404, "", None),
    ] {
        let (url, task) = server(status, None, body).await;
        let result = OpenAiDriver::new(AuthConfig::LocalLlm { base_url: url })
            .run_turn(request())
            .await;
        match result {
            Err(RuntimeError::ModelUnavailable {
                status: got,
                reason,
            }) => {
                assert_eq!(got, status);
                assert_eq!(reason.as_deref(), expected);
            }
            _ => panic!("expected ModelUnavailable for {status}"),
        }
        task.await.unwrap();
    }
}
#[tokio::test]
async fn provider_error_reason_is_cut_to_a_short_length() {
    let (url, task) = server(500, None, &"y".repeat(4_000)).await;
    let result = OpenAiDriver::new(AuthConfig::LocalLlm { base_url: url })
        .run_turn(request())
        .await;
    match result {
        Err(RuntimeError::ProviderError(message)) => assert!(message.chars().count() <= 220),
        _ => panic!("expected a provider error"),
    }
    task.await.unwrap();
}
#[tokio::test]
async fn incomplete_stream_is_error() {
    let (url, task) = server(200, None, "data: {\"choices\":[]}\n\n").await;
    let events = collect(
        OpenAiDriver::new(AuthConfig::LocalLlm { base_url: url })
            .run_turn(request())
            .await
            .unwrap(),
        None,
    )
    .await;
    assert!(matches!(events.last(),Some(TurnEvent::Error{code,..}) if code=="protocol_error"));
    task.await.unwrap();
}
#[tokio::test]
async fn http_402_is_credits_exhausted_and_not_a_rate_limit() {
    let (url, task) = server(402, None, "").await;
    let result = OpenAiDriver::new(AuthConfig::LocalLlm { base_url: url })
        .run_turn(request())
        .await;
    let error = result.err().expect("402 fails the start");
    assert!(matches!(
        error,
        RuntimeError::CreditsExhausted {
            retry_after_secs: None
        }
    ));
    assert!(matches!(
        error.event_with_message("x".into()),
        TurnEvent::Error { code, retryable: true, .. } if code == "credits_exhausted"
    ));
    task.await.unwrap();
}

#[derive(Default)]
struct Sink(std::sync::Mutex<Vec<RateLimitSnapshot>>);
impl RateLimitSink for Sink {
    fn record(&self, snapshot: RateLimitSnapshot) {
        self.0.lock().unwrap().push(snapshot);
    }
}

#[tokio::test]
async fn groq_headers_reach_the_sink_on_success_without_extra_events() {
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let extra = "x-ratelimit-limit-requests: 1000\r\nx-ratelimit-remaining-requests: 999\r\nx-ratelimit-reset-requests: 1m30s\r\n";
    let (url, task) = server_with(200, None, body, extra).await;
    let sink = Arc::new(Sink::default());
    let mut req = request();
    req.rate_limits = Some(sink.clone());
    let events = collect(
        OpenAiDriver::new(AuthConfig::LocalLlm { base_url: url })
            .run_turn(req)
            .await
            .unwrap(),
        None,
    )
    .await;
    // イベントは本文と完了だけ。
    assert!(
        events
            .iter()
            .all(|e| matches!(e, TurnEvent::TextDelta { .. } | TurnEvent::Done { .. })),
        "{events:?}"
    );
    task.await.unwrap();
    let seen = sink.0.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].windows[0].name, "requests");
    assert_eq!(seen[0].windows[0].remaining, Some(999.0));
}

#[tokio::test]
async fn openrouter_429_headers_reach_the_sink_before_the_error_is_returned() {
    let extra = "X-RateLimit-Limit: 20\r\nX-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: 4102444800000\r\nretry-after: 7\r\n";
    let (url, task) = server_with(429, None, "", extra).await;
    let sink = Arc::new(Sink::default());
    let mut req = request();
    req.rate_limits = Some(sink.clone());
    let result = OpenAiDriver::new(AuthConfig::LocalLlm { base_url: url })
        .run_turn(req)
        .await;
    assert!(matches!(
        result.err(),
        Some(RuntimeError::RateLimited {
            retry_after_secs: Some(7),
            ..
        })
    ));
    task.await.unwrap();
    let seen = sink.0.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].windows[0].name, "requests");
    assert_eq!(seen[0].windows[0].limit, Some(20.0));
    assert_eq!(seen[0].windows[0].remaining, Some(0.0));
}

#[tokio::test]
async fn no_headers_means_the_sink_is_not_called() {
    let (url, task) = server(402, None, "").await;
    let sink = Arc::new(Sink::default());
    let mut req = request();
    req.rate_limits = Some(sink.clone());
    let _ = OpenAiDriver::new(AuthConfig::LocalLlm { base_url: url })
        .run_turn(req)
        .await;
    task.await.unwrap();
    assert!(sink.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn send_chat_reports_status_reason_and_retry_after() {
    use kotoyose_runtime::drivers::openai_http::{UpstreamError, send_chat};
    let (url, task) = server_with(
        429,
        None,
        r#"{"error":{"message":"slow down"}}"#,
        "retry-after: 7\r\n",
    )
    .await;
    let body = serde_json::json!({"model":"test-model","stream":true});
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let error = send_chat(&reqwest::Client::new(), &url, None, &body, None, deadline)
        .await
        .unwrap_err();
    assert_eq!(
        error,
        UpstreamError::Status {
            status: 429,
            reason: Some("slow down".into()),
            retry_after_secs: Some(7)
        }
    );
    task.await.unwrap();
}

/// SSE を応答させ、`(推論, 本文, 最後の Usage の (時間, 分子, 出どころ))` を返す。
async fn streamed(body: &str) -> (String, String, Option<(u64, Option<u64>, RateSource)>) {
    let (url, task) = server(200, None, Box::leak(body.to_owned().into_boxed_str())).await;
    let driver = OpenAiDriver::new(AuthConfig::LocalLlm { base_url: url });
    let events = collect(driver.run_turn(request()).await.unwrap(), None).await;
    success(&events, None);
    task.await.unwrap();
    let (mut thinking, mut text, mut timing) = (String::new(), String::new(), None);
    for event in events {
        match event {
            TurnEvent::ThinkingDelta { text: delta } => thinking.push_str(&delta),
            TurnEvent::TextDelta { text: delta, .. } => text.push_str(&delta),
            TurnEvent::Usage {
                generation_ms,
                generation_tokens,
                rate_source,
                ..
            } => {
                timing = generation_ms
                    .zip(rate_source)
                    .map(|(ms, source)| (ms, generation_tokens, source));
            }
            _ => {}
        }
    }
    (thinking, text, timing)
}

const DONE: &str = "data: [DONE]\n\n";
const USAGE: &str =
    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":40}}\n\n";

fn chunk(delta: serde_json::Value) -> String {
    format!(
        "data: {}\n\n",
        serde_json::json!({"choices":[{"delta":delta}]})
    )
}

#[tokio::test]
async fn reasoning_is_streamed_apart_from_the_answer() {
    let body = [
        chunk(serde_json::json!({"reasoning_content":"think "})),
        chunk(serde_json::json!({"reasoning":"more"})),
        chunk(serde_json::json!({"reasoning":"!","reasoning_content":"!"})),
        chunk(serde_json::json!({"content":"answer","reasoning_content":null})),
        USAGE.into(),
        DONE.into(),
    ]
    .concat();
    let (thinking, text, timing) = streamed(&body).await;
    assert_eq!(
        (thinking.as_str(), text.as_str()),
        ("think more!", "answer")
    );
    assert!(matches!(timing, Some((_, None, RateSource::Measured))));
}

#[tokio::test]
async fn llama_cpp_timings_win_over_our_measurement() {
    let timings =
        "data: {\"choices\":[],\"timings\":{\"predicted_ms\":661.064,\"predicted_n\":35}}\n\n";
    for order in [[USAGE, timings], [timings, USAGE]] {
        let body = [
            chunk(serde_json::json!({"content":"a"})),
            order.concat(),
            DONE.into(),
        ]
        .concat();
        assert_eq!(
            streamed(&body).await.2,
            Some((661, Some(35), RateSource::Server))
        );
    }
}

/// 推論を流さないサーバーでは、区間が推論の時間を含まないので、速度を出さない。
#[tokio::test]
async fn hidden_reasoning_has_no_generation_time() {
    let usage = "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":400,\"completion_tokens_details\":{\"reasoning_tokens\":390}}}\n\n";
    let body = [
        chunk(serde_json::json!({"content":"a"})),
        usage.into(),
        DONE.into(),
    ]
    .concat();
    assert_eq!(streamed(&body).await.2, None);
}

/// vLLM は `--enable-per-request-metrics` のとき、最後の usage のまとまりに `metrics` を付ける。
#[tokio::test]
async fn vllm_generation_time_wins_over_our_measurement() {
    let usage = "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":40},\"metrics\":{\"generation_time_ms\":1240.5,\"tokens_per_second\":103.2}}\n\n";
    let body = [
        chunk(serde_json::json!({"content":"a"})),
        usage.into(),
        DONE.into(),
    ]
    .concat();
    assert_eq!(
        streamed(&body).await.2,
        Some((1241, None, RateSource::Server))
    );
}
