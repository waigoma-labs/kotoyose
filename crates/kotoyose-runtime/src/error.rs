use kotoyose_domain::TurnEvent;
use regex::Regex;
use std::sync::LazyLock;
use thiserror::Error;

const EXECUTION_LIMIT_PREFIX: &str = "turn execution limit exceeded: ";

/// 外部プロセスや接続の失敗。秘密値や provider 応答本文は保持しない。
#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("authentication failed")]
    AuthenticationFailed,
    #[error("unsupported model")]
    UnsupportedModel,
    /// API が 404 / 410 で model を受け付けなかった。理由は秘匿処理済みの短い文。
    #[error("model unavailable: HTTP {status}{}", reason.as_ref().map(|r| format!(": {r}")).unwrap_or_default())]
    ModelUnavailable { status: u16, reason: Option<String> },
    /// 利用制限。再試行までの秒数が通知された場合は保持する。
    #[error("rate limited: {message}")]
    RateLimited {
        message: String,
        retry_after_secs: Option<u64>,
    },
    /// 残高切れ (HTTP 402 など)。キー全体を休ませる。再試行までの秒数が通知された場合は保持する。
    #[error("credits exhausted")]
    CreditsExhausted { retry_after_secs: Option<u64> },
    #[error("capacity exhausted")]
    CapacityExhausted,
    #[error("child '{0}' is not connected")]
    ChildUnavailable(String),
    #[error("turn timed out")]
    Timeout,
    /// 承認待ちを除く実行時間の上限に達した。
    #[error("{EXECUTION_LIMIT_PREFIX}{limit_seconds}")]
    ExecutionLimit { limit_seconds: u64 },
    #[error("turn cancelled")]
    Cancelled,
    #[error("process failed: {0}")]
    ProcessFailed(String),
    #[error("protocol error: {0}")]
    ProtocolError(String),
    #[error("isolation error: {0}")]
    IsolationError(String),
    #[error("provider error: {0}")]
    ProviderError(String),
    /// エージェントが、断られた道具の後で turn を自分で取り消した。値は断った道具の一覧
    /// (title と kind。生のままで、伏せは server 側の経路で行う)。再試行しても同じ道具で断られる。
    #[error("The agent cancelled the turn after a tool was refused: {0}")]
    ToolRefused(String),
}
impl From<std::io::Error> for RuntimeError {
    fn from(_: std::io::Error) -> Self {
        Self::ProcessFailed("I/O failure".into())
    }
}
impl From<serde_json::Error> for RuntimeError {
    fn from(_: serde_json::Error) -> Self {
        Self::ProtocolError("invalid JSON".into())
    }
}
/// 残高切れの表現。`credits` / `balance` の単語だけでは判定しない (誤って長く止めないため)。
const CREDITS_MARKERS: [&str; 4] = [
    "insufficient balance",
    "insufficient credits",
    "insufficient_quota",
    "payment required",
];

static STATUS_402: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\b(?:http|status|error|code)[\s:"']+402\b"#).expect("status pattern")
});
static STATUS_429: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:\b(?:http|status|error|code)[\s:\"']+429\b|\"429\")"#).expect("status pattern")
});

fn provider_messages(value: &serde_json::Value) -> impl Iterator<Item = &str> {
    [value, &value["error"], &value["result"], &value["message"]]
        .into_iter()
        .flat_map(|entry| ["result", "error", "message"].map(|key| &entry[key]))
        .chain([value])
        .filter_map(serde_json::Value::as_str)
}

/// 残高切れか。文字列の欄 (`error` / `message` / `result`) と数値の `code: 402` だけを見る。
fn credits_exhausted(value: &serde_json::Value) -> bool {
    let coded = [value, &value["error"]]
        .into_iter()
        .any(|entry| entry["code"].as_u64() == Some(402) || entry["code"].as_str() == Some("402"));
    coded
        || provider_messages(value)
            .map(str::to_ascii_lowercase)
            .any(|text| {
                CREDITS_MARKERS.iter().any(|m| text.contains(m)) || STATUS_402.is_match(&text)
            })
}

impl RuntimeError {
    /// Provider の構造化エラーを分類する。応答本文や秘密値はエラーへ持ち込まない。
    pub fn classify_provider(value: &serde_json::Value) -> Self {
        if credits_exhausted(value) {
            return Self::CreditsExhausted {
                retry_after_secs: value["retry_after_secs"].as_u64(),
            };
        }
        let mut text = value.to_string();
        text.make_ascii_lowercase();
        if [
            "rate_limit",
            "rate-limit",
            "ratelimitexceeded",
            "usagelimitexceeded",
            "resource_exhausted",
            "quota exceeded",
            "overloaded",
            "rate limit",
            "too many requests",
            "usage limit",
        ]
        .iter()
        .any(|marker| text.contains(marker))
            || STATUS_429.is_match(&text)
        {
            Self::RateLimited {
                message: "provider usage limit reached".into(),
                retry_after_secs: value["retry_after_secs"].as_u64(),
            }
        } else if provider_messages(value).any(crate::quota::login_required) {
            Self::AuthenticationFailed
        } else {
            Self::ProviderError("provider request failed".into())
        }
    }
    /// Host と Child が共有する timeout イベントから実行時間の上限を取り出す。
    pub fn execution_limit_seconds(code: &str, message: &str) -> Option<u64> {
        if code != "timeout" {
            return None;
        }
        message.strip_prefix(EXECUTION_LIMIT_PREFIX)?.parse().ok()
    }

    pub(crate) fn event(&self) -> TurnEvent {
        self.event_with_message(self.to_string())
    }

    /// 呼び出し側で秘匿処理したメッセージを使い、実行エラーの分類と再試行可否を保持する。
    pub fn event_with_message(&self, message: String) -> TurnEvent {
        TurnEvent::Error {
            code: match self {
                Self::AuthenticationFailed => "authentication_failed",
                // 新しい wire code は増やさず、既存の unsupported_model に載せる。
                Self::UnsupportedModel | Self::ModelUnavailable { .. } => "unsupported_model",
                Self::RateLimited { .. } => "rate_limited",
                Self::CreditsExhausted { .. } => "credits_exhausted",
                Self::CapacityExhausted => "capacity_exhausted",
                Self::ChildUnavailable(_) => "child_unavailable",
                Self::Timeout | Self::ExecutionLimit { .. } => "timeout",
                Self::Cancelled => "cancelled",
                Self::ProcessFailed(_) => "process_failed",
                Self::ProtocolError(_) => "protocol_error",
                Self::IsolationError(_) => "isolation_error",
                Self::ProviderError(_) => "provider_error",
                Self::ToolRefused(_) => "tool_refused",
            }
            .into(),
            message,
            retryable: matches!(
                self,
                Self::RateLimited { .. }
                    | Self::CreditsExhausted { .. }
                    | Self::CapacityExhausted
                    | Self::ChildUnavailable(_)
                    | Self::Timeout
                    | Self::ExecutionLimit { .. }
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn event_with_message_preserves_code_and_uses_supplied_message() {
        let error = RuntimeError::RateLimited {
            message: "private".into(),
            retry_after_secs: None,
        };
        assert!(matches!(error.event_with_message("redacted".into()),
            TurnEvent::Error { code, message, retryable: true }
                if code == "rate_limited" && message == "redacted"));
    }

    #[test]
    fn a_refused_tool_has_its_own_wire_code_and_is_not_retryable() {
        let event = RuntimeError::ToolRefused("Run ls (execute)".into()).event();
        assert!(
            matches!(event, TurnEvent::Error { code, message, retryable: false }
            if code == "tool_refused" && message.ends_with("Run ls (execute)"))
        );
    }

    #[test]
    fn unavailable_child_remains_retryable_like_capacity_exhaustion() {
        for error in [
            RuntimeError::CapacityExhausted,
            RuntimeError::ChildUnavailable("win".into()),
        ] {
            assert!(matches!(
                error.event(),
                TurnEvent::Error {
                    retryable: true,
                    ..
                }
            ));
        }
        assert!(
            matches!(RuntimeError::ChildUnavailable("win".into()).event(), TurnEvent::Error { code, message, .. } if code == "child_unavailable" && message == "child 'win' is not connected")
        );
    }

    #[test]
    fn classifies_provider_limits_without_copying_diagnostics() {
        for text in ["port 14290", "request 4290", "id 1429", "429 unrelated"] {
            assert!(
                matches!(
                    RuntimeError::classify_provider(&serde_json::json!({"message":text})),
                    RuntimeError::ProviderError(_)
                ),
                "{text}"
            );
        }
        for text in [
            "status: 429",
            "status 429",
            "error 429",
            "code: 429",
            "too many requests",
            "usage limit",
        ] {
            assert!(
                matches!(
                    RuntimeError::classify_provider(&serde_json::json!({"message":text})),
                    RuntimeError::RateLimited { .. }
                ),
                "{text}"
            );
        }
        for marker in [
            "HTTP 429",
            "error_rate_limit",
            "rate_limit_exceeded",
            "overloaded",
            "rateLimitExceeded",
            "usageLimitExceeded",
            "RESOURCE_EXHAUSTED",
            "RATE_LIMITED",
            "quota exceeded",
        ] {
            let error = RuntimeError::classify_provider(
                &serde_json::json!({"error": marker,"retry_after_secs":17}),
            );
            assert!(
                matches!(
                    error,
                    RuntimeError::RateLimited {
                        retry_after_secs: Some(17),
                        ..
                    }
                ),
                "{marker}"
            );
            assert!(matches!(
                error.event(),
                TurnEvent::Error {
                    retryable: true,
                    ..
                }
            ));
        }
        assert!(matches!(
            RuntimeError::classify_provider(&serde_json::json!({"message":"bad input"})),
            RuntimeError::ProviderError(_)
        ));
    }
}

#[cfg(test)]
mod credits_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credits_exhaustion_is_told_apart_from_a_rate_limit() {
        for value in [
            json!({"error":"Insufficient Balance"}),
            json!({"error":{"message":"Insufficient credits. Add more using https://openrouter.ai/credits"}}),
            json!({"message":"insufficient_quota"}),
            json!({"result":"API Error: Payment Required"}),
            json!({"message":"HTTP 402"}),
            json!({"error":"status: 402"}),
            json!({"code":402,"message":"nope"}),
            json!({"code":"402"}),
        ] {
            assert!(
                matches!(
                    RuntimeError::classify_provider(&value),
                    RuntimeError::CreditsExhausted { .. }
                ),
                "{value}"
            );
        }
        let error = RuntimeError::classify_provider(
            &json!({"error":"insufficient balance","retry_after_secs":90}),
        );
        assert!(matches!(
            error,
            RuntimeError::CreditsExhausted {
                retry_after_secs: Some(90)
            }
        ));
        assert!(matches!(
            error.event(),
            TurnEvent::Error { code, retryable: true, .. } if code == "credits_exhausted"
        ));
    }

    #[test]
    fn the_words_credits_and_balance_alone_do_not_stop_a_key() {
        for value in [
            json!({"message":"your credits are shown in the balance panel"}),
            json!({"message":"port 14020"}),
            json!({"id":"request-402-a","error":"request failed"}),
            json!({"message":"rate limit","note":"insufficient balance"}),
            json!({"code":4020}),
        ] {
            assert!(
                !matches!(
                    RuntimeError::classify_provider(&value),
                    RuntimeError::CreditsExhausted { .. }
                ),
                "{value}"
            );
        }
    }
}

#[cfg(test)]
mod authentication_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn provider_login_markers_are_scoped_to_error_strings() {
        let expired = "Failed to authenticate. API Error: 401 OAuth access token has expired. Re-authenticate to continue.";
        for error in [
            json!(expired),
            json!({"result":expired}),
            json!({"message":expired}),
            json!({"error":{"message":expired}}),
        ] {
            assert!(matches!(
                RuntimeError::classify_provider(&error),
                RuntimeError::AuthenticationFailed
            ));
        }
        assert!(matches!(
            RuntimeError::classify_provider(
                &json!({"id":"request-401-a","error":"request failed"})
            ),
            RuntimeError::ProviderError(_)
        ));
        assert!(matches!(
            RuntimeError::classify_provider(&json!({"error":expired,"message":"rate limit"})),
            RuntimeError::RateLimited { .. }
        ));
    }
}
