use crate::{RateSource, TurnEvent};
use serde::{Deserialize, Serialize};

const CHARS_PER_TOKEN: usize = 4;
const MIN_GENERATION_MS: i32 = 500;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TurnMetrics {
    pub ttft_ms: Option<i32>,
    pub gen_ms: Option<i32>,
    pub tokens: Option<i32>,
    pub estimated: Option<bool>,
    pub tokens_per_second: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gen_source: Option<RateSource>,
}

impl TurnMetrics {
    /// `gen_source` が無ければ速度は出さない。出どころを記録する前の行は、時間の測り方が違う。
    pub fn new(
        ttft_ms: Option<i32>,
        gen_ms: Option<i32>,
        tokens: Option<i32>,
        estimated: Option<bool>,
        gen_source: Option<RateSource>,
    ) -> Self {
        Self {
            ttft_ms,
            gen_ms,
            tokens,
            estimated,
            tokens_per_second: gen_ms
                .filter(|ms| gen_source.is_some() && *ms >= MIN_GENERATION_MS)
                .zip(tokens.filter(|tokens| *tokens > 0))
                .map(|(ms, tokens)| f64::from(tokens) * 1000.0 / f64::from(ms)),
            gen_source,
        }
    }
}

/// 受信時点からのマイクロ秒と、シーケンス順のイベントを使って終端時の指標を求める。
///
/// 生成時間は `Usage` の `generation_ms` だけを使う。イベントの時刻は道具の引数の生成や実行と
/// 区別できないので、例外は、トークン数が返らず道具も使わなかった turn の見積もりだけ。
pub fn compute(events: impl IntoIterator<Item = (i64, TurnEvent)>) -> TurnMetrics {
    let mut first = None;
    // 本文と思考の最初と最後。見積もりにだけ使う。
    let mut output_window: Option<(i64, i64)> = None;
    let mut used_tool = false;
    let mut chars = 0_usize;
    let mut provider_tokens = None;
    // 時間と分子は同じ `Usage` から採り、範囲をそろえる。
    let mut reported = None;

    for (ts, event) in events {
        match event {
            TurnEvent::TextDelta { text, .. } | TurnEvent::ThinkingDelta { text, .. }
                if !text.is_empty() =>
            {
                chars = chars.saturating_add(text.chars().count());
                output_window = Some((output_window.map_or(ts, |(start, _)| start), ts));
            }
            TurnEvent::ToolCall { .. } => used_tool = true,
            TurnEvent::Usage {
                completion_tokens,
                generation_ms,
                generation_tokens,
                rate_source,
                ..
            } => {
                if completion_tokens > 0 {
                    provider_tokens = Some(clamp(completion_tokens));
                }
                if completion_tokens > 0 || generation_ms.is_some() {
                    reported = generation_ms.zip(rate_source).map(|(ms, source)| {
                        let tokens = generation_tokens.unwrap_or(completion_tokens);
                        (clamp(ms), clamp(tokens), source)
                    });
                }
                continue;
            }
            _ => continue,
        }
        first.get_or_insert(ts);
    }

    let millis = |us: i64| (us / 1000).clamp(0, i64::from(i32::MAX)) as i32;
    let ttft = first.map(millis);
    if let Some((ms, tokens, source)) = reported {
        return TurnMetrics::new(
            ttft,
            Some(ms),
            Some(tokens).filter(|tokens| *tokens > 0),
            Some(source == RateSource::Estimated),
            Some(source),
        );
    }
    if let Some(tokens) = provider_tokens {
        return TurnMetrics::new(ttft, None, Some(tokens), Some(false), None);
    }
    if chars == 0 {
        return TurnMetrics::new(ttft, None, None, None, None);
    }
    let window = output_window
        .filter(|_| !used_tool)
        .map(|(start, end)| millis(end.saturating_sub(start)));
    TurnMetrics::new(
        ttft,
        window,
        Some(clamp(chars.div_ceil(CHARS_PER_TOKEN) as u64)),
        Some(true),
        window.map(|_| RateSource::Estimated),
    )
}

fn clamp(value: u64) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn event(kind: &str) -> TurnEvent {
        serde_json::from_value(match kind {
            "text" => json!({"type":"text_delta","text":"あいうえお"}),
            "empty" => json!({"type":"text_delta","text":""}),
            "thinking" => json!({"type":"thinking_delta","text":"abc"}),
            "tool" => json!({"type":"tool_call","id":"t","name":"Read","kind":"read","title":"Read","status":"running"}),
            "result" => json!({"type":"tool_result","id":"t","is_error":false,"summary":""}),
            "usage" => return usage(12, json!({})),
            "zero" => return usage(0, json!({})),
            code => json!({"type":"error","code":code,"message":"ended","retryable":false}),
        }).unwrap()
    }

    fn usage(completion_tokens: u64, extra: Value) -> TurnEvent {
        let mut value = json!({"type":"usage","prompt_tokens":10,"completion_tokens":completion_tokens,"cache_read_tokens":0,"cache_write_tokens":0});
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }

    fn run(events: &[(i64, &str)]) -> TurnMetrics {
        compute(events.iter().map(|&(ms, kind)| (ms * 1000, event(kind))))
    }

    #[test]
    fn estimates_a_rate_only_without_provider_tokens_and_tools() {
        let metrics = run(&[(100, "thinking"), (300, "text"), (900, "text")]);
        assert_eq!(
            metrics,
            TurnMetrics::new(
                Some(100),
                Some(800),
                Some(4),
                Some(true),
                Some(RateSource::Estimated)
            )
        );
        assert_eq!(metrics.tokens_per_second, Some(5.0));
        let metrics = run(&[(100, "text"), (900, "failed")]);
        assert_eq!((metrics.gen_ms, metrics.tokens_per_second), (Some(0), None));

        for (name, events) in [
            ("tool", &[(100, "text"), (200, "tool"), (3000, "text")][..]),
            ("tokens", &[(100, "text"), (900, "text"), (901, "usage")]),
            ("zero tokens with a tool", &[(100, "tool"), (900, "zero")]),
        ] {
            let metrics = run(events);
            assert_eq!(metrics.ttft_ms, Some(100), "{name}");
            assert_eq!(metrics.gen_ms, None, "{name}");
            assert_eq!(metrics.gen_source, None, "{name}");
            assert_eq!(metrics.tokens_per_second, None, "{name}");
        }
        let empty = run(&[(100, "empty"), (600, "result")]);
        assert_eq!(empty, TurnMetrics::new(None, None, None, None, None));
    }

    #[test]
    fn the_reported_generation_time_is_the_only_rate_source() {
        let measured = json!({"generation_ms":2000,"rate_source":"measured"});
        let metrics = compute([
            (100_000, event("text")),
            (110_000, event("tool")),
            (9_000_000, event("result")),
            (9_100_000, usage(100, measured.clone())),
        ]);
        assert_eq!(
            metrics,
            TurnMetrics::new(
                Some(100),
                Some(2000),
                Some(100),
                Some(false),
                Some(RateSource::Measured)
            )
        );
        assert_eq!(metrics.tokens_per_second, Some(50.0));
        // 分子が別に来るときは、そちらを使う。
        let top_level = json!({"generation_ms":2000,"generation_tokens":40,"rate_source":"server"});
        let metrics = compute([(0, usage(100, top_level))]);
        assert_eq!(metrics.tokens_per_second, Some(20.0));
        assert_eq!(metrics.gen_source, Some(RateSource::Server));
        // 0.5 秒の下限は残る。
        let short = json!({"generation_ms":12,"rate_source":"measured"});
        assert_eq!(compute([(0, usage(2072, short))]).tokens_per_second, None);
        // 後の Usage に時間が無ければ、前の時間を別の範囲のトークンに当てない。
        let metrics = compute([(0, usage(10, measured)), (1, usage(30, json!({})))]);
        assert_eq!(
            (metrics.tokens, metrics.tokens_per_second),
            (Some(30), None)
        );
    }

    #[test]
    fn a_row_without_a_source_has_no_rate() {
        let old = TurnMetrics::new(Some(100), Some(2000), Some(100), Some(false), None);
        assert_eq!((old.gen_ms, old.tokens_per_second), (Some(2000), None));
    }

    /// 版の違う相手: 項目が無い・知らない項目や値がある。
    #[test]
    fn usage_from_other_versions_is_readable() {
        let old = usage(12, json!({}));
        assert!(
            serde_json::to_value(&old)
                .unwrap()
                .get("generation_ms")
                .is_none()
        );
        let newer = usage(
            12,
            json!({"generation_ms":1000,"rate_source":"satellite","future_field":1}),
        );
        assert!(matches!(
            newer,
            TurnEvent::Usage {
                generation_ms: Some(1000),
                rate_source: None,
                ..
            }
        ));
        assert_eq!(compute([(0, newer)]).tokens_per_second, None);
    }

    #[test]
    fn last_positive_provider_usage_overrides_estimates() {
        let metrics = run(&[(0, "text"), (500, "text"), (600, "zero"), (700, "usage")]);
        assert_eq!(metrics.tokens, Some(12));
        assert_eq!(metrics.estimated, Some(false));
        let metrics = run(&[(0, "text"), (500, "text"), (600, "zero")]);
        assert_eq!(metrics.tokens, Some(3));
        assert_eq!(metrics.tokens_per_second, Some(6.0));
        let metrics = run(&[(0, "usage"), (1, "zero")]);
        assert_eq!(metrics.tokens, Some(12));
        assert_eq!(metrics.gen_ms, None);
    }

    #[test]
    fn estimates_round_up_at_character_boundaries() {
        for (chars, tokens) in [(7, 2), (8, 2), (9, 3)] {
            let metrics = compute([(
                0,
                TurnEvent::TextDelta {
                    text: "字".repeat(chars),
                    block: None,
                },
            )]);
            assert_eq!(metrics.tokens, Some(tokens));
        }
    }
}
