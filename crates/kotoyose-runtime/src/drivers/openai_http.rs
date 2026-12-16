//! OpenAI 互換 Chat Completions の送信を openai driver と Host の bridge で共有する。

use crate::{RateLimitSink, RuntimeError};
use futures_util::StreamExt;
use serde_json::Value;
use std::sync::Arc;

/// 送信先が返した失敗。呼び出し側が自分のエラー型へ変換する。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamError {
    /// 2xx 以外の応答。`reason` は本文から取れた短い理由 (秘密は伏せ済み)。
    Status {
        status: u16,
        reason: Option<String>,
        retry_after_secs: Option<u64>,
    },
    /// 接続や送信の失敗。
    Transport,
    /// 応答ヘッダーが期限までに返らなかった。
    Timeout,
}

impl From<UpstreamError> for RuntimeError {
    fn from(error: UpstreamError) -> Self {
        match error {
            UpstreamError::Status {
                status: 401 | 403, ..
            } => RuntimeError::AuthenticationFailed,
            UpstreamError::Status {
                status: 402,
                retry_after_secs,
                ..
            } => RuntimeError::CreditsExhausted { retry_after_secs },
            UpstreamError::Status {
                status: 429,
                retry_after_secs,
                ..
            } => RuntimeError::RateLimited {
                message: "HTTP 429".into(),
                retry_after_secs,
            },
            // 404 / 410 は model が提供されていない合図。呼び出し側が選択肢から外せるよう区別する。
            UpstreamError::Status {
                status: status @ (404 | 410),
                reason,
                ..
            } => RuntimeError::ModelUnavailable { status, reason },
            UpstreamError::Status { status, reason, .. } => {
                RuntimeError::ProviderError(match reason {
                    Some(reason) => format!("HTTP {status}: {reason}"),
                    None => format!("HTTP {status}"),
                })
            }
            UpstreamError::Transport => RuntimeError::ProviderError("HTTP transport failed".into()),
            UpstreamError::Timeout => RuntimeError::Timeout,
        }
    }
}

/// `{base}/chat/completions` へ POST する。`deadline` は応答ヘッダーを待つ間だけに使い、本文の読み取りは呼び出し側が行う。
pub async fn send_chat(
    client: &reqwest::Client,
    base_url: &str,
    key: Option<&str>,
    body: &Value,
    sink: Option<&Arc<dyn RateLimitSink>>,
    deadline: tokio::time::Instant,
) -> Result<reqwest::Response, UpstreamError> {
    let mut request = client
        .post(format!(
            "{}/chat/completions",
            base_url.trim_end_matches('/')
        ))
        .json(body);
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let response = tokio::time::timeout_at(deadline, request.send())
        .await
        .map_err(|_| UpstreamError::Timeout)?
        .map_err(|error| {
            if error.is_timeout() {
                UpstreamError::Timeout
            } else {
                UpstreamError::Transport
            }
        })?;
    // 失敗の応答でも、読めた残量を sink へ渡す。イベントには流さない。
    if let Some(sink) = sink
        && let Some(snapshot) =
            crate::rate_limits::parse_rate_limit_headers(response.headers(), chrono::Utc::now())
    {
        sink.record(snapshot);
    }
    let status = response.status().as_u16();
    if (200..=299).contains(&status) {
        return Ok(response);
    }
    let retry_after_secs = retry_after(&response);
    let secrets: Vec<String> = key.iter().map(|k| (*k).to_owned()).collect();
    let reason = error_reason(response, &secrets).await;
    Err(UpstreamError::Status {
        status,
        reason,
        retry_after_secs,
    })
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
#[cfg(test)]
mod tests {
    use super::*;

    /// 公開前の漏れ検査に掛からないよう、キーの形の値は連結で組み立てる。
    fn fake_key() -> String {
        ["sk", "secret-key-12345"].join("-")
    }

    fn reason(body: &str) -> Option<String> {
        reason_from_body(body.as_bytes(), &[fake_key()])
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
        let body = format!(
            r#"{{"error":{{"message":"bad key {} given"}}}}"#,
            fake_key()
        );
        let leaked = reason(&body).unwrap();
        assert!(!leaked.contains(&fake_key()), "{leaked}");
    }
}
