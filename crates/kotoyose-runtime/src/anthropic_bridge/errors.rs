//! 変換先の失敗を Anthropic のエラーへ写す。
use serde_json::{Value, json};

/// 変換先の失敗 (HTTP 番号と、取り出し済みの短い理由)。
pub struct UpstreamFailure {
    pub status: u16,
    pub reason: Option<String>,
}

/// 文脈長の超過と判断する語 (小文字で含むか)。
const CONTEXT_WORDS: [&str; 5] = [
    "context length",
    "context_length",
    "maximum context",
    "too many tokens",
    "prompt is too long",
];
/// message の最大文字数。
const MESSAGE_LIMIT: usize = 200;

/// (Claude Code へ返す HTTP 番号, error.type, message)。
pub fn anthropic_error(failure: &UpstreamFailure) -> (u16, &'static str, String) {
    let reason = failure.reason.as_deref().unwrap_or("");
    let (status, kind, default) = match failure.status {
        400 => {
            let lower = reason.to_lowercase();
            if CONTEXT_WORDS.iter().any(|w| lower.contains(w)) {
                let message = cap(&format!("prompt is too long: {reason}"));
                return (400, "invalid_request_error", message);
            }
            (400, "invalid_request_error", "invalid request")
        }
        401 => (401, "authentication_error", "authentication failed"),
        403 => (403, "permission_error", "permission denied"),
        404 | 410 => (404, "not_found_error", "model not found"),
        413 => (413, "request_too_large", "request too large"),
        402 | 429 => (429, "rate_limit_error", "rate limited"),
        500 | 502 | 503 => (529, "overloaded_error", "upstream is overloaded"),
        _ => (500, "api_error", "upstream error"),
    };
    let message = if reason.is_empty() { default } else { reason };
    (status, kind, cap(message))
}

fn cap(text: &str) -> String {
    text.chars().take(MESSAGE_LIMIT).collect()
}

pub fn error_body(kind: &str, message: &str) -> Value {
    json!({"type": "error", "error": {"type": kind, "message": message}})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(status: u16, reason: Option<&str>) -> (u16, &'static str, String) {
        anthropic_error(&UpstreamFailure {
            status,
            reason: reason.map(str::to_owned),
        })
    }

    #[test]
    fn error_table() {
        let (s, k, m) = map(400, Some("maximum context length is 8192 tokens"));
        assert_eq!((s, k), (400, "invalid_request_error"));
        assert!(m.starts_with("prompt is too long: "));
        assert_eq!(map(400, Some("bad field")).1, "invalid_request_error");
        assert!(
            !map(400, Some("bad field"))
                .2
                .starts_with("prompt is too long")
        );
        assert_eq!(map(401, None).1, "authentication_error");
        assert_eq!(
            map(403, None),
            (403, "permission_error", "permission denied".to_string())
        );
        assert_eq!(map(404, None).0, 404);
        assert_eq!(map(410, None).1, "not_found_error");
        assert_eq!(
            map(413, None),
            (413, "request_too_large", "request too large".to_string())
        );
        assert_eq!(map(429, None).1, "rate_limit_error");
        assert_eq!(map(402, None).0, 429);
        for s in [500, 502, 503] {
            assert_eq!(map(s, None).0, 529);
            assert_eq!(map(s, None).1, "overloaded_error");
        }
        for w in [
            "context_length_exceeded",
            "Too many tokens",
            "prompt is too long",
        ] {
            assert!(
                map(400, Some(w)).2.starts_with("prompt is too long: "),
                "{w}"
            );
        }
    }

    #[test]
    fn message_is_capped_and_body_shaped() {
        let long = "x".repeat(500);
        assert!(map(500, Some(&long)).2.chars().count() <= 200);
        assert_eq!(
            error_body("api_error", "m"),
            json!({"type": "error", "error": {"type": "api_error", "message": "m"}})
        );
    }
}
