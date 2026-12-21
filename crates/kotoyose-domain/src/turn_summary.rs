//! ターンごとの要約 (steps / usage / context breakdown) と、会話全体の合計。
//!
//! Console の `chat-metrics.js` (`mergeUsage` / `computeSessionMetrics`) と同じ規則を Rust に写したもの。
//! 規則を変えるときは JS 側と、`tests/turn_summary.rs` の入力表を一緒に直す。

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

/// 保存する要約の形式の版。
pub const SUMMARY_VERSION: u32 = 1;

/// ターン内の usage を合成した値。無い値は 0 にせず `None` のままにする。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Number>,
    /// 合成後は `true` のときだけ立つ。入力側の「明示的な false」と「未指定」を区別するため Option にしてある。
    #[serde(default, skip_serializing_if = "is_not_true")]
    pub input_includes_cache: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cache_read_unknown: bool,
}

fn is_not_true(value: &Option<bool>) -> bool {
    *value != Some(true)
}

impl Usage {
    /// 数値でない値と null は「無い」として扱う。JSON の数値は常に有限なので `finiteNumber` と同じ。
    pub fn from_value(value: &Value) -> Self {
        let number = |key: &str| value.get(key).and_then(Value::as_number).cloned();
        Self {
            prompt_tokens: number("prompt_tokens"),
            completion_tokens: number("completion_tokens"),
            cache_read_tokens: number("cache_read_tokens"),
            cache_write_tokens: number("cache_write_tokens"),
            context_tokens: number("context_tokens"),
            context_window: number("context_window"),
            cost_usd: number("cost_usd"),
            input_includes_cache: value.get("input_includes_cache").and_then(Value::as_bool),
            cache_read_unknown: value.get("cache_read_unknown") == Some(&Value::Bool(true)),
        }
    }

    /// `interactions` 行そのものが持つトークン数 (JS の `usageFromTurnFields` 相当)。
    pub fn from_row_tokens(tokens_in: Option<i32>, tokens_out: Option<i32>) -> Option<Self> {
        merge_usage(
            None,
            &Self {
                prompt_tokens: tokens_in.map(Number::from),
                completion_tokens: tokens_out.map(Number::from),
                ..Self::default()
            },
        )
    }

    fn has_number(&self) -> bool {
        [
            &self.prompt_tokens,
            &self.completion_tokens,
            &self.cache_read_tokens,
            &self.cache_write_tokens,
            &self.context_tokens,
            &self.context_window,
            &self.cost_usd,
        ]
        .iter()
        .any(|field| field.is_some())
    }
}

/// ターン内の usage を合成する。各数値は新しい非 null を採り、無ければ前の値を残す。
/// 数値が 1 つも無く cache_read_unknown でもなければ `None`。
pub fn merge_usage(prev: Option<&Usage>, next: &Usage) -> Option<Usage> {
    let none = Usage::default();
    let prev = prev.unwrap_or(&none);
    let pick = |next: &Option<Number>, prev: &Option<Number>| next.clone().or_else(|| prev.clone());
    let mut merged = Usage {
        prompt_tokens: pick(&next.prompt_tokens, &prev.prompt_tokens),
        completion_tokens: pick(&next.completion_tokens, &prev.completion_tokens),
        cache_read_tokens: pick(&next.cache_read_tokens, &prev.cache_read_tokens),
        cache_write_tokens: pick(&next.cache_write_tokens, &prev.cache_write_tokens),
        context_tokens: pick(&next.context_tokens, &prev.context_tokens),
        context_window: pick(&next.context_window, &prev.context_window),
        cost_usd: pick(&next.cost_usd, &prev.cost_usd),
        input_includes_cache: None,
        cache_read_unknown: false,
    };
    let has_field = merged.has_number();
    if next.input_includes_cache.or(prev.input_includes_cache) == Some(true) {
        merged.input_includes_cache = Some(true);
    }
    let cache_read_unknown =
        next.cache_read_unknown || (next.cache_read_tokens.is_none() && prev.cache_read_unknown);
    if cache_read_unknown {
        merged.cache_read_tokens = None;
        merged.cache_read_unknown = true;
    }
    (has_field || cache_read_unknown).then_some(merged)
}

/// 完了・失敗・キャンセルで 1 回だけ計算して `interactions.turn_summary` に保存する値。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TurnSummary {
    pub v: u32,
    /// `tool_call` イベントの数。
    pub steps: u64,
    pub usage: Option<Usage>,
    /// `turn_started` の context_breakdown。無ければ null。
    pub context_breakdown: Option<Value>,
}

impl Default for TurnSummary {
    fn default() -> Self {
        Self {
            v: SUMMARY_VERSION,
            steps: 0,
            usage: None,
            context_breakdown: None,
        }
    }
}

/// 要約に使うイベントの kind。読み込む側はこれだけに絞る。
/// `turn_started` は SSE のフレームでしかなく保存されないので含めない (保存済みの値は `metadata.context_breakdown`)。
pub const SUMMARY_EVENT_KINDS: &[&str] = &["tool_call", "usage"];

/// 行のトークン数 → `metadata.usage` → `usage` イベントの順に合成する (JS の `extractTurnSummary` と同じ)。
/// `context_breakdown` は `turn_started` の payload を優先し、無ければ `metadata.context_breakdown`。
pub fn summarize<'a>(
    tokens_in: Option<i32>,
    tokens_out: Option<i32>,
    metadata: &Value,
    events: impl IntoIterator<Item = (&'a str, Option<&'a Value>)>,
) -> TurnSummary {
    let mut usage = Usage::from_row_tokens(tokens_in, tokens_out);
    if let Some(recorded) = metadata.get("usage").filter(|value| value.is_object()) {
        usage = merge_usage(usage.as_ref(), &Usage::from_value(recorded));
    }
    let mut context_breakdown = metadata
        .get("context_breakdown")
        .filter(|value| !value.is_null())
        .cloned();
    let mut steps = 0;
    for (kind, payload) in events {
        match (kind, payload) {
            ("tool_call", _) => steps += 1,
            ("usage", Some(payload)) => {
                usage = merge_usage(usage.as_ref(), &Usage::from_value(payload));
            }
            ("turn_started", Some(payload)) => {
                if let Some(breakdown) = payload.get("context_breakdown").filter(|v| !v.is_null()) {
                    context_breakdown = Some(breakdown.clone());
                }
            }
            _ => {}
        }
    }
    TurnSummary {
        v: SUMMARY_VERSION,
        steps,
        usage,
        context_breakdown,
    }
}

/// 合計に入れる 1 ターン分。要約が無い (未知の) ターンは `steps = None`、usage は行のトークン数だけ。
pub struct TotalsRow {
    pub usage: Option<Usage>,
    pub steps: Option<u64>,
}

impl TotalsRow {
    pub fn known(summary: &TurnSummary) -> Self {
        Self {
            usage: summary.usage.clone(),
            steps: Some(summary.steps),
        }
    }

    pub fn unknown(tokens_in: Option<i32>, tokens_out: Option<i32>) -> Self {
        Self {
            usage: Usage::from_row_tokens(tokens_in, tokens_out),
            steps: None,
        }
    }
}

/// JSON では整数に見える値は整数で出す (`30.0` ではなく `30`)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quantity(pub f64);

impl Serialize for Quantity {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.fract() == 0.0 && self.0.abs() < 9_007_199_254_740_992.0 {
            serializer.serialize_i64(self.0 as i64)
        } else {
            serializer.serialize_f64(self.0)
        }
    }
}

/// 終了状態のターンだけの合計。Console の `computeSessionMetrics` の定義に合わせる。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SessionTotals {
    pub turns: u64,
    /// 1 行でも未知なら null。
    pub steps: Option<u64>,
    /// `uncached 入力 + completion + cache_read + cache_write` の合計。どれも未知なら null。
    pub total_tokens: Option<Quantity>,
    pub prompt_tokens: Option<Quantity>,
    pub completion_tokens: Option<Quantity>,
    /// cache_read が分かるターンの合計。どれも未知なら null (`cache_read_sum` と同じ値)。
    pub cache_read_tokens: Option<Quantity>,
    pub cache_write_tokens: Option<Quantity>,
    /// prompt が分かるターンの uncached 入力の合計。
    pub uncached_input: Option<Quantity>,
    pub cost_usd: Option<Quantity>,
    /// cache % の分母に使う。cache_read が分かるターンの uncached 入力の合計 (JS の `promptSum`)。
    pub cache_prompt_sum: Quantity,
    /// cache_read が分かるターンの合計。どれも未知なら null (JS の `cacheReadSum`)。
    pub cache_read_sum: Option<Quantity>,
    /// cache_read が分かるターンの cache_write の合計 (JS の `cacheWriteSum`)。
    pub cache_write_sum: Quantity,
}

fn uncached_input(prompt: f64, read: Option<f64>, includes_cache: bool) -> f64 {
    if includes_cache {
        (prompt - read.unwrap_or(0.0)).max(0.0)
    } else {
        prompt
    }
}

fn add(sum: &mut Option<f64>, value: Option<f64>) {
    if let Some(value) = value {
        *sum = Some(sum.unwrap_or(0.0) + value);
    }
}

pub fn compute_totals(rows: impl IntoIterator<Item = TotalsRow>) -> SessionTotals {
    let (mut turns, mut steps, mut steps_known) = (0_u64, 0_u64, true);
    let (mut total_tokens, mut prompt_sum, mut completion_sum) = (None, None, None);
    let (mut cache_write_all, mut uncached_sum, mut cost_sum) = (None, None, None);
    let (mut cache_prompt_sum, mut cache_read_sum, mut cache_write_sum) = (0.0, None, 0.0);
    for row in rows {
        turns += 1;
        match row.steps {
            Some(count) => steps += count,
            None => steps_known = false,
        }
        let Some(usage) = row.usage else { continue };
        let value = |field: &Option<Number>| field.as_ref().and_then(Number::as_f64);
        let prompt = value(&usage.prompt_tokens);
        let completion = value(&usage.completion_tokens);
        let read = value(&usage.cache_read_tokens);
        let write = value(&usage.cache_write_tokens);
        let uncached = prompt
            .map(|prompt| uncached_input(prompt, read, usage.input_includes_cache == Some(true)));
        if uncached.is_some() || completion.is_some() || read.is_some() || write.is_some() {
            let sum = uncached.unwrap_or(0.0)
                + completion.unwrap_or(0.0)
                + read.unwrap_or(0.0)
                + write.unwrap_or(0.0);
            total_tokens = Some(total_tokens.unwrap_or(0.0) + sum);
        }
        add(&mut prompt_sum, prompt);
        add(&mut completion_sum, completion);
        add(&mut cache_write_all, write);
        add(&mut uncached_sum, uncached);
        add(&mut cost_sum, value(&usage.cost_usd));
        if let Some(read) = read {
            cache_prompt_sum += uncached.unwrap_or(0.0);
            cache_write_sum += write.unwrap_or(0.0);
            cache_read_sum = Some(cache_read_sum.unwrap_or(0.0) + read);
        }
    }
    let quantity = |sum: Option<f64>| sum.map(Quantity);
    SessionTotals {
        turns,
        steps: steps_known.then_some(steps),
        total_tokens: quantity(total_tokens),
        prompt_tokens: quantity(prompt_sum),
        completion_tokens: quantity(completion_sum),
        cache_read_tokens: quantity(cache_read_sum),
        cache_write_tokens: quantity(cache_write_all),
        uncached_input: quantity(uncached_sum),
        cost_usd: quantity(cost_sum),
        cache_prompt_sum: Quantity(cache_prompt_sum),
        cache_read_sum: quantity(cache_read_sum),
        cache_write_sum: Quantity(cache_write_sum),
    }
}
