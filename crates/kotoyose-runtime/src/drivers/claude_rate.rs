//! Claude の stream から、最上位の応答の生成時間と出力トークンを測る。
//!
//! 時間と分子は同じ応答からだけ足し、範囲をそろえる。子の agent の応答は呼び出し側が渡さない。

use kotoyose_domain::{RateSource, TurnEvent};
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;

/// turn の始めからの累計。`result` が複数回でも戻さないので、最後の値がそのまま turn 全体になる。
#[derive(Default)]
pub(super) struct GenerationClock {
    open: Response,
    elapsed: Duration,
    tokens: u64,
    /// 開いている応答は時刻が信用できないので、次の `message_start` まで数えない。
    skip: bool,
}

/// これより長く読みが止まると、その間に届いた行の時刻がずれる。
const STALL: Duration = Duration::from_millis(100);

#[derive(Default, Clone, Copy)]
struct Response {
    /// 最初の `content_block_start` と、最後に届いた stream のイベントの時刻。
    span: Option<(Instant, Instant)>,
    /// `message_delta` の `usage.output_tokens` (応答内の累計)。
    tokens: Option<u64>,
}

impl Response {
    /// 時間とトークン数の両方がそろった応答だけを数える。
    fn counted(self) -> Option<(Duration, u64)> {
        let (start, last) = self.span?;
        let tokens = self.tokens.filter(|tokens| *tokens > 0)?;
        Some((last.saturating_duration_since(start), tokens))
    }
}

impl GenerationClock {
    /// `event` は最上位 (`parent_tool_use_id` なし) の `stream_event` の中身、`at` は行が届いた時刻。
    pub(super) fn observe(&mut self, event: &Value, at: Instant) {
        match event["type"].as_str() {
            Some("message_start") => {
                self.close();
                self.skip = false;
            }
            Some("content_block_start") if !self.skip => {
                self.open.span.get_or_insert((at, at)).1 = at;
            }
            Some(kind @ ("content_block_delta" | "content_block_stop" | "message_delta"))
            | Some(kind @ "message_stop") => {
                if let Some((_, last)) = &mut self.open.span {
                    *last = at;
                }
                if kind == "message_delta" {
                    self.open.tokens = event["usage"]["output_tokens"].as_u64();
                } else if kind == "message_stop" {
                    self.close();
                }
            }
            _ => {}
        }
    }

    /// 承認や質問の答えを `waited` だけ待ち、stream を読まなかった。待つ間に届いた行は後でまとめて
    /// 読むので、開いている応答の区間は実際より長くも短くもなる。
    pub(super) fn stalled(&mut self, waited: Duration) {
        if waited >= STALL && self.open.span.is_some() {
            self.open = Response::default();
            self.skip = true;
        }
    }

    fn close(&mut self) {
        if let Some((elapsed, tokens)) = std::mem::take(&mut self.open).counted() {
            self.elapsed += elapsed;
            self.tokens = self.tokens.saturating_add(tokens);
        }
    }

    /// `Usage` に累計を載せる。`message_stop` が来ていない応答も、最後のイベントまでを数える。
    pub(super) fn apply(&self, usage: &mut TurnEvent) {
        let (elapsed, tokens) = self
            .open
            .counted()
            .map_or((self.elapsed, self.tokens), |(elapsed, tokens)| {
                (self.elapsed + elapsed, self.tokens.saturating_add(tokens))
            });
        if tokens == 0 {
            return;
        }
        if let TurnEvent::Usage {
            generation_ms,
            generation_tokens,
            rate_source,
            ..
        } = usage
        {
            *generation_ms = Some(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX));
            *generation_tokens = Some(tokens);
            *rate_source = Some(RateSource::Measured);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::claude_steer::add_usage;
    use super::*;
    use serde_json::json;

    fn measured(events: &[(u64, Value)]) -> Option<(u64, u64)> {
        let origin = Instant::now();
        let mut clock = GenerationClock::default();
        for (ms, event) in events {
            clock.observe(event, origin + Duration::from_millis(*ms));
        }
        let mut usage = super::super::usage(&json!({}));
        clock.apply(&mut usage);
        match usage {
            TurnEvent::Usage {
                generation_ms,
                generation_tokens,
                ..
            } => generation_ms.zip(generation_tokens),
            _ => None,
        }
    }

    fn start() -> Value {
        json!({"type":"message_start","message":{"usage":{"output_tokens":1}}})
    }
    fn block(kind: &str) -> Value {
        json!({"type":"content_block_start","content_block":{"type":kind}})
    }
    fn delta() -> Value {
        json!({"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"x"}})
    }
    fn tokens(n: u64) -> Value {
        json!({"type":"message_delta","usage":{"output_tokens":n}})
    }
    fn stop() -> Value {
        json!({"type":"message_stop"})
    }

    #[test]
    fn covers_each_response_and_skips_the_waits_between_them() {
        let events = [
            // 空の思考と、引数の長い道具の呼び出し 2 件 (並列)。
            (1000, start()),
            (3000, block("thinking")),
            (6000, block("tool_use")),
            (9000, delta()),
            (9500, block("tool_use")),
            (10000, delta()),
            (10100, tokens(700)),
            (10200, stop()),
            // 道具の実行と次の応答の待ち。
            (60000, start()),
            (62000, block("text")),
            (63000, tokens(100)),
            (63000, stop()),
        ];
        assert_eq!(measured(&events), Some((8200, 800)));
    }

    /// `result` ごとの合計は、トークン数は足し、時間と分子は累計の最新を採る。
    #[test]
    fn two_results_keep_time_and_tokens_in_the_same_range() {
        let origin = Instant::now();
        let mut clock = GenerationClock::default();
        let mut total = None;
        for (from, output) in [(0, 30), (10_000, 50)] {
            for (ms, event) in [(0, start()), (0, block("text")), (1000, tokens(output))] {
                clock.observe(&event, origin + Duration::from_millis(from + ms));
            }
            clock.observe(&stop(), origin + Duration::from_millis(from + 1000));
            let mut result = super::super::usage(&json!({"output_tokens":output}));
            clock.apply(&mut result);
            total = Some(add_usage(total.take(), result));
        }
        assert!(matches!(
            total,
            Some(TurnEvent::Usage {
                completion_tokens: 80,
                generation_ms: Some(2000),
                generation_tokens: Some(80),
                ..
            })
        ));
    }

    #[test]
    fn a_response_interrupted_by_a_wait_is_left_out() {
        let origin = Instant::now();
        let at = |ms| origin + Duration::from_millis(ms);
        let mut clock = GenerationClock::default();
        for event in [start(), block("tool_use")] {
            clock.observe(&event, at(0));
        }
        // 短い判定では区間を捨てない。
        clock.stalled(Duration::from_millis(5));
        assert!(clock.open.span.is_some());
        clock.stalled(Duration::from_secs(30));
        // 待つ間に届いていた行は、まとめて読まれる。
        for event in [block("tool_use"), tokens(900), stop()] {
            clock.observe(&event, at(30_000));
        }
        assert_eq!(clock.tokens, 0);
        for (ms, event) in [
            (31_000, start()),
            (31_000, block("text")),
            (32_000, tokens(10)),
            (32_000, stop()),
        ] {
            clock.observe(&event, at(ms));
        }
        assert_eq!((clock.elapsed.as_millis(), clock.tokens), (1000, 10));
    }

    #[test]
    fn a_cut_off_response_ends_at_its_last_event_and_needs_its_tokens() {
        let cut = [(0, start()), (100, block("text")), (900, tokens(40))];
        assert_eq!(measured(&cut), Some((800, 40)));
        // トークン数が届かなかった応答は、時間も数えない。
        let retried = [
            (0, start()),
            (100, block("text")),
            (5000, delta()),
            (6000, start()),
            (6100, block("text")),
            (7100, tokens(50)),
            (7100, stop()),
            (8000, start()),
            (8100, block("text")),
            (9000, delta()),
        ];
        assert_eq!(measured(&retried), Some((1000, 50)));
        assert_eq!(measured(&[(0, start()), (100, block("text"))]), None);
    }
}
