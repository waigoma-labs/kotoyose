//! 応答ヘッダーの残量 (`x-ratelimit-*`) の読み取りと、受け取り口 (`RateLimitSink`)。
//! driver はサーバの状態を知らないので、読めた値を sink へ渡すだけにする。
//! 値はイベントにも記録にも流さない (`TurnRequest::rate_limits` は直列化されない)。
use chrono::{DateTime, Duration, Utc};
use reqwest::header::HeaderMap;

/// 残量の窓 1 件。読めた値だけ `Some` になる。
#[derive(Debug, Clone, PartialEq)]
pub struct RateLimitWindow {
    /// 窓の名前 (`requests_day`、`tokens_minute`、`requests`)。
    pub name: String,
    pub remaining: Option<f64>,
    pub limit: Option<f64>,
    pub resets_at: Option<DateTime<Utc>>,
}

/// 1 回の応答から読めた残量。
#[derive(Debug, Clone, PartialEq)]
pub struct RateLimitSnapshot {
    pub windows: Vec<RateLimitWindow>,
    /// 値の出どころ (`headers`)。
    pub source: String,
}

/// 応答ヘッダーから読んだ残量の受け取り口。サーバが実行するキーに結び付けて渡す。
/// 429 / 402 の応答でも `Err` を返す前に呼ばれる。実装は短時間で返ること。
pub trait RateLimitSink: Send + Sync {
    fn record(&self, snapshot: RateLimitSnapshot);
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok().map(str::trim)
}

fn number(headers: &HeaderMap, name: &str) -> Option<f64> {
    header(headers, name)?
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0)
}

fn after(now: DateTime<Utc>, seconds: f64) -> Option<DateTime<Utc>> {
    // 異常に大きな値は、日時として扱わない。
    if !seconds.is_finite() || !(0.0..=366.0 * 86_400.0).contains(&seconds) {
        return None;
    }
    now.checked_add_signed(Duration::milliseconds((seconds * 1000.0) as i64))
}

/// Groq の回復までの時間 (`2m59.56s`、`7.66s`、`250ms`、`1d2h`)。単位なしの数値は秒。
fn duration_seconds(text: &str) -> Option<f64> {
    let text = text.trim();
    if let Ok(seconds) = text.parse::<f64>() {
        return Some(seconds);
    }
    let mut rest = text;
    let mut total = 0.0;
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        if end == 0 {
            return None;
        }
        let amount: f64 = rest[..end].parse().ok()?;
        rest = &rest[end..];
        let (unit, length) = if rest.starts_with("ms") {
            (0.001, 2)
        } else if rest.starts_with('d') {
            (86_400.0, 1)
        } else if rest.starts_with('h') {
            (3_600.0, 1)
        } else if rest.starts_with('m') {
            (60.0, 1)
        } else if rest.starts_with('s') {
            (1.0, 1)
        } else {
            return None;
        };
        total += amount * unit;
        rest = &rest[length..];
    }
    Some(total)
}

/// OpenRouter の `X-RateLimit-Reset` (エポックのミリ秒)。秒のエポックと、小さい値 (残り秒) も受ける。
fn epoch_reset(value: f64, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if value > 1e11 {
        DateTime::from_timestamp_millis(value as i64)
    } else if value > 1e9 {
        DateTime::from_timestamp(value as i64, 0)
    } else {
        after(now, value)
    }
}

fn groq_window(
    headers: &HeaderMap,
    kind: &str,
    name: &str,
    now: DateTime<Utc>,
) -> Option<RateLimitWindow> {
    let limit = number(headers, &format!("x-ratelimit-limit-{kind}"));
    let remaining = number(headers, &format!("x-ratelimit-remaining-{kind}"));
    let resets_at = header(headers, &format!("x-ratelimit-reset-{kind}"))
        .and_then(duration_seconds)
        .and_then(|seconds| after(now, seconds));
    (limit.is_some() || remaining.is_some() || resets_at.is_some()).then(|| RateLimitWindow {
        name: name.into(),
        remaining,
        limit,
        resets_at,
    })
}

/// 応答ヘッダーから残量を読む。読めた値がなければ `None`。
/// Groq の形 (`x-ratelimit-{limit,remaining,reset}-{requests,tokens}`、requests は 1 日、tokens は 1 分) を先に見て、
/// なければ OpenRouter の 429 の形 (`X-RateLimit-{Limit,Remaining,Reset}`) を `requests` の窓として読む。
pub fn parse_rate_limit_headers(
    headers: &HeaderMap,
    now: DateTime<Utc>,
) -> Option<RateLimitSnapshot> {
    let mut windows: Vec<_> = [
        groq_window(headers, "requests", "requests_day", now),
        groq_window(headers, "tokens", "tokens_minute", now),
    ]
    .into_iter()
    .flatten()
    .collect();
    if windows.is_empty() {
        let limit = number(headers, "x-ratelimit-limit");
        let remaining = number(headers, "x-ratelimit-remaining");
        let resets_at = number(headers, "x-ratelimit-reset").and_then(|v| epoch_reset(v, now));
        if limit.is_some() || remaining.is_some() || resets_at.is_some() {
            windows.push(RateLimitWindow {
                name: "requests".into(),
                remaining,
                limit,
                resets_at,
            });
        }
    }
    (!windows.is_empty()).then(|| RateLimitSnapshot {
        windows,
        source: "headers".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderName, HeaderValue};

    fn map(pairs: &[(&str, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(k, v)| {
                (
                    HeaderName::from_bytes(k.as_bytes()).unwrap(),
                    HeaderValue::from_str(v).unwrap(),
                )
            })
            .collect()
    }

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap()
    }

    #[test]
    fn groq_headers_give_a_day_requests_window_and_a_minute_tokens_window() {
        let headers = map(&[
            ("x-ratelimit-limit-requests", "14400"),
            ("x-ratelimit-remaining-requests", "14370"),
            ("x-ratelimit-reset-requests", "2m59.56s"),
            ("x-ratelimit-limit-tokens", "18000"),
            ("x-ratelimit-remaining-tokens", "17997"),
            ("x-ratelimit-reset-tokens", "7.66s"),
        ]);
        let snapshot = parse_rate_limit_headers(&headers, now()).unwrap();
        assert_eq!(snapshot.source, "headers");
        assert_eq!(snapshot.windows.len(), 2);
        let requests = &snapshot.windows[0];
        assert_eq!(requests.name, "requests_day");
        assert_eq!(requests.limit, Some(14400.0));
        assert_eq!(requests.remaining, Some(14370.0));
        assert_eq!(
            requests.resets_at,
            Some(now() + Duration::milliseconds(179_560))
        );
        let tokens = &snapshot.windows[1];
        assert_eq!(tokens.name, "tokens_minute");
        assert_eq!(tokens.remaining, Some(17997.0));
        assert_eq!(
            tokens.resets_at,
            Some(now() + Duration::milliseconds(7_660))
        );
    }

    #[test]
    fn openrouter_429_headers_give_a_requests_window_from_the_epoch_millis_reset() {
        let reset = 1_800_000_060_000u64.to_string();
        let headers = map(&[
            ("x-ratelimit-limit", "20"),
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", &reset),
        ]);
        let snapshot = parse_rate_limit_headers(&headers, now()).unwrap();
        assert_eq!(snapshot.windows.len(), 1);
        let window = &snapshot.windows[0];
        assert_eq!(window.name, "requests");
        assert_eq!(window.limit, Some(20.0));
        assert_eq!(window.remaining, Some(0.0));
        assert_eq!(window.resets_at, Some(now() + Duration::seconds(60)));
    }

    #[test]
    fn unreadable_or_missing_headers_give_nothing() {
        assert!(parse_rate_limit_headers(&HeaderMap::new(), now()).is_none());
        let headers = map(&[
            ("x-ratelimit-limit-requests", "many"),
            ("x-ratelimit-remaining-requests", "-3"),
            ("x-ratelimit-reset-requests", "soon"),
        ]);
        assert!(parse_rate_limit_headers(&headers, now()).is_none());
        // 読めた値だけ使う。
        let headers = map(&[
            ("x-ratelimit-limit-requests", "100"),
            ("x-ratelimit-remaining-requests", "x"),
        ]);
        let window = &parse_rate_limit_headers(&headers, now()).unwrap().windows[0];
        assert_eq!((window.limit, window.remaining), (Some(100.0), None));
    }

    #[test]
    fn durations_accept_compound_units_milliseconds_and_bare_seconds() {
        assert_eq!(duration_seconds("1h2m3.5s"), Some(3723.5));
        assert_eq!(duration_seconds("250ms"), Some(0.25));
        assert_eq!(duration_seconds("1d"), Some(86_400.0));
        assert_eq!(duration_seconds("12"), Some(12.0));
        assert_eq!(duration_seconds("5x"), None);
        assert_eq!(duration_seconds(""), None);
    }
}
