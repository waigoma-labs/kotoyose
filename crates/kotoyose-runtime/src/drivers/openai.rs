use crate::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
use async_trait::async_trait;
use futures_util::StreamExt;
use kotoyose_domain::{AuthConfig, TurnEvent};
use serde_json::{Value, json};

/// OpenAI 互換 Chat Completions SSE 接続。
pub struct OpenAiDriver {
    auth: AuthConfig,
    client: reqwest::Client,
}
impl OpenAiDriver {
    /// 認証方式と既定の実行コマンドを設定する。秘密の解決は turn 入力を優先する。
    pub fn new(auth: AuthConfig) -> Self {
        Self {
            auth,
            client: reqwest::Client::new(),
        }
    }
}
#[async_trait]
impl AgentDriver for OpenAiDriver {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let (base, key) = match &self.auth {
            AuthConfig::ApiKey { base_url, env, .. } => (
                base_url.as_deref().unwrap_or("https://api.openai.com/v1"),
                req.resolved_secret
                    .clone()
                    .or_else(|| env.as_ref().and_then(|e| std::env::var(e).ok())),
            ),
            AuthConfig::LocalLlm { base_url } => (base_url.as_str(), None),
            _ => return Err(RuntimeError::AuthenticationFailed),
        };
        if matches!(self.auth, AuthConfig::ApiKey { .. }) && key.is_none() {
            return Err(RuntimeError::AuthenticationFailed);
        }
        let mut messages = serde_json::to_value(&req.messages)?;
        if let Some(system) = req.system_prompt {
            messages
                .as_array_mut()
                .expect("messages array")
                .insert(0, json!({"role":"system","content":system}));
        }
        let mut body = json!({"model":req.model,"messages":messages,"stream":true,"stream_options":{"include_usage":true}});
        if let Some(effort) = req.reasoning_effort {
            body["reasoning_effort"] = json!(effort);
        }
        let limit = move || RuntimeError::ExecutionLimit {
            limit_seconds: req.timeout_seconds,
        };
        let deadline =
            tokio::time::Instant::now() + std::time::Duration::from_secs(req.timeout_seconds);
        let mut request = self
            .client
            .post(format!("{}/chat/completions", base.trim_end_matches('/')))
            .json(&body);
        let secrets: Vec<String> = key.iter().cloned().collect();
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        let response = tokio::time::timeout_at(deadline, request.send())
            .await
            .map_err(|_| limit())?
            .map_err(http_error)?;
        // 429 / 402 で Err を返す前も含め、読めた残量を sink へ渡す。イベントには流さない。
        if let Some(sink) = &req.rate_limits
            && let Some(snapshot) =
                crate::rate_limits::parse_rate_limit_headers(response.headers(), chrono::Utc::now())
        {
            sink.record(snapshot);
        }
        match response.status().as_u16() {
            200..=299 => {}
            401 | 403 => return Err(RuntimeError::AuthenticationFailed),
            402 => {
                return Err(RuntimeError::CreditsExhausted {
                    retry_after_secs: retry_after(&response),
                });
            }
            429 => {
                return Err(RuntimeError::RateLimited {
                    message: "HTTP 429".into(),
                    retry_after_secs: retry_after(&response),
                });
            }
            code => {
                let reason = error_reason(response, &secrets).await;
                // 404 / 410 は model が提供されていない合図。呼び出し側が選択肢から外せるよう区別する。
                if matches!(code, 404 | 410) {
                    return Err(RuntimeError::ModelUnavailable {
                        status: code,
                        reason,
                    });
                }
                return Err(RuntimeError::ProviderError(match reason {
                    Some(reason) => format!("HTTP {code}: {reason}"),
                    None => format!("HTTP {code}"),
                }));
            }
        }
        Ok(Box::pin(async_stream::stream! {
            let mut chunks = response.bytes_stream();
            let mut buffer = Vec::new();
            let mut finish = "stop".to_owned();
            let mut done = false;
            loop {
                let chunk = match tokio::time::timeout_at(deadline, chunks.next()).await {
                    Ok(Some(chunk)) => chunk,
                    Ok(None) => break,
                    Err(_) => { yield limit().event(); return; }
                };
                let bytes = match chunk {
                    Ok(bytes) => bytes,
                    Err(error) => { yield http_error(error).event(); return; }
                };
                buffer.extend_from_slice(&bytes);
                if buffer.len() > 4 * 1024 * 1024 {
                    yield RuntimeError::ProtocolError("SSE line too large".into()).event();
                    return;
                }
                while let Some(pos) = buffer.iter().position(|b| *b == b'\n') {
                    let line: Vec<_> = buffer.drain(..=pos).collect();
                    let line = match std::str::from_utf8(&line) {
                        Ok(line) => line.trim_end_matches(['\r', '\n']),
                        Err(_) => {
                            yield RuntimeError::ProtocolError("invalid SSE UTF-8".into()).event();
                            return;
                        }
                    };
                    let Some(data) = line.strip_prefix("data:") else { continue; };
                    let data = data.trim_start();
                    if data == "[DONE]" { done = true; break; }
                    let value: Value = match serde_json::from_str(data) {
                        Ok(value) => value,
                        Err(_) => {
                            yield RuntimeError::ProtocolError("invalid SSE JSON".into()).event();
                            return;
                        }
                    };
                    if value.get("error").is_some() {
                        yield RuntimeError::classify_provider(&value["error"]).event();
                        return;
                    }
                    if let Some(choices) = value["choices"].as_array() {
                        for choice in choices {
                            if let Some(text) = choice["delta"]["content"].as_str() {
                                yield TurnEvent::TextDelta { text: text.into(), block: None };
                            }
                            if let Some(reason) = choice["finish_reason"].as_str() {
                                finish = reason.into();
                            }
                        }
                    }
                    if value["usage"].is_object() {
                        let mut usage = super::usage(&value["usage"]);
                        if let TurnEvent::Usage { input_includes_cache, .. } = &mut usage {
                            *input_includes_cache = true;
                        }
                        yield usage;
                    }
                }
                if done { break; }
            }
            if done {
                yield TurnEvent::Done { runtime_session_id: None, finish_reason: finish };
            } else {
                yield RuntimeError::ProtocolError("missing SSE completion".into()).event();
            }
        }))
    }
}
/// 応答本文を読む上限と待ち時間。本文が止まっても turn を待たせない。
const ERROR_BODY_LIMIT: usize = 4096;
const ERROR_BODY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
const ERROR_REASON_CHARS: usize = 200;

async fn error_reason(response: reqwest::Response, secrets: &[String]) -> Option<String> {
    let body = tokio::time::timeout(ERROR_BODY_TIMEOUT, async {
        let mut chunks = response.bytes_stream();
        let mut body = Vec::new();
        while let Some(Ok(chunk)) = chunks.next().await {
            body.extend_from_slice(&chunk);
            if body.len() >= ERROR_BODY_LIMIT {
                body.truncate(ERROR_BODY_LIMIT);
                break;
            }
        }
        body
    })
    .await
    .ok()?;
    reason_from_body(&body, secrets)
}

/// 失敗応答の本文から、人が読める理由を 1 つ取り出す。秘密値は伏せ、長さを切り詰める。
fn reason_from_body(body: &[u8], secrets: &[String]) -> Option<String> {
    let text = String::from_utf8_lossy(body);
    let raw = match serde_json::from_str::<Value>(&text) {
        Ok(value) => json_reason(&value)?,
        // JSON でない本文 (HTML など) は理由として使わない。
        Err(_) if text.trim_start().starts_with(['<', '{', '[']) => return None,
        Err(_) => text.into_owned(),
    };
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let redacted = crate::redact::redact(&collapsed, secrets);
    let reason: String = redacted.chars().take(ERROR_REASON_CHARS).collect();
    (!reason.is_empty()).then_some(reason)
}

fn json_reason(value: &Value) -> Option<String> {
    let text = |v: &Value| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let error = &value["error"];
    text(&error["message"])
        .or_else(|| text(error))
        .or_else(|| text(&value["detail"]))
        .or_else(|| text(&value["message"]))
        .or_else(|| text(&value["title"]))
}

fn retry_after(response: &reqwest::Response) -> Option<u64> {
    response
        .headers()
        .get("retry-after")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.parse().ok())
}
fn http_error(error: reqwest::Error) -> RuntimeError {
    if error.is_timeout() {
        RuntimeError::Timeout
    } else {
        RuntimeError::ProviderError("HTTP transport failed".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason(body: &str) -> Option<String> {
        reason_from_body(body.as_bytes(), &["sk-secret-key-12345".to_owned()])
    }

    #[test]
    fn picks_the_most_specific_field() {
        assert_eq!(
            reason(r#"{"error":{"message":"no such model"},"title":"Not Found"}"#).as_deref(),
            Some("no such model")
        );
        assert_eq!(reason(r#"{"error":"plain"}"#).as_deref(), Some("plain"));
        assert_eq!(
            reason(r#"{"title":"Gone","detail":"The model has reached its end of life"}"#)
                .as_deref(),
            Some("The model has reached its end of life")
        );
        assert_eq!(reason(r#"{"message":"m"}"#).as_deref(), Some("m"));
        assert_eq!(reason(r#"{"title":"Gone"}"#).as_deref(), Some("Gone"));
    }

    #[test]
    fn plain_text_is_collapsed_and_html_or_empty_is_dropped() {
        assert_eq!(
            reason("not   found\n here").as_deref(),
            Some("not found here")
        );
        assert_eq!(reason("<html>boom</html>"), None);
        assert_eq!(reason(""), None);
        assert_eq!(reason(r#"{"other":1}"#), None);
    }

    #[test]
    fn long_reasons_are_cut_and_keys_are_redacted() {
        let long = reason(&format!(r#"{{"detail":"{}"}}"#, "x".repeat(5000))).unwrap();
        assert_eq!(long.chars().count(), ERROR_REASON_CHARS);
        let leaked =
            reason(r#"{"error":{"message":"bad key sk-secret-key-12345 given"}}"#).unwrap();
        assert!(!leaked.contains("sk-secret-key-12345"), "{leaked}");
    }
}
