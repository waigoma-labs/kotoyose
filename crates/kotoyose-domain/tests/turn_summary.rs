//! ターン要約の計算を、Console の `chat-metrics.js` と同じ入力表で固定する。
//!
//! 入力表は `tests/fixtures/turn_summary_tables.json` にあり、JS 側の
//! `assets/console/js/pages/chat/chat-metrics-shared.test.mjs` も同じファイルを読む。
//! 規則を変えるときは、表を直して Rust と JS の両方の試験を通す。
use kotoyose_domain::turn_summary::{
    SessionTotals, TotalsRow, TurnSummary, Usage, compute_totals, merge_usage, summarize,
};
use serde_json::{Value, json};

/// Rust と JS で共有する入力表。
fn tables() -> Value {
    serde_json::from_str(include_str!(
        "../../../tests/fixtures/turn_summary_tables.json"
    ))
    .expect("shared turn summary tables")
}

fn usage_merge_cases() -> Value {
    tables()["usage_merge_cases"].clone()
}

fn summary_cases() -> Value {
    tables()["summary_cases"].clone()
}

fn totals_cases() -> Value {
    tables()["totals_cases"].clone()
}

fn usage_of(value: &Value) -> Option<Usage> {
    (!value.is_null()).then(|| Usage::from_value(value))
}

/// 期待値と同じ JSON の形で比べる (数値は整数のまま出る)。
fn json_of<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap()
}

#[test]
fn usage_merge_matches_the_shared_table() {
    for case in usage_merge_cases().as_array().unwrap() {
        let mut merged: Option<Usage> = None;
        for input in case["inputs"].as_array().unwrap() {
            merged = merge_usage(merged.as_ref(), &Usage::from_value(input));
        }
        assert_eq!(json_of(&merged), case["expected"], "case: {}", case["name"]);
    }
}

#[test]
fn summary_matches_the_shared_table() {
    for case in summary_cases().as_array().unwrap() {
        let events = case["events"].as_array().unwrap();
        let summary = summarize(
            case["tokens_in"].as_i64().map(|v| v as i32),
            case["tokens_out"].as_i64().map(|v| v as i32),
            &case["metadata"],
            events
                .iter()
                .map(|event| (event["kind"].as_str().unwrap(), Some(&event["payload"]))),
        );
        let expected = &case["expected"];
        assert_eq!(summary.v, 1, "case: {}", case["name"]);
        assert_eq!(
            json!(summary.steps),
            expected["steps"],
            "case: {}",
            case["name"]
        );
        assert_eq!(
            json_of(&summary.usage),
            expected["usage"],
            "case: {}",
            case["name"]
        );
        assert_eq!(
            json_of(&summary.context_breakdown),
            expected["context_breakdown"],
            "case: {}",
            case["name"]
        );
    }
}

fn totals_of(turns: &Value) -> SessionTotals {
    compute_totals(turns.as_array().unwrap().iter().map(|turn| TotalsRow {
        usage: usage_of(&turn["usage"]),
        steps: turn["steps"].as_u64(),
    }))
}

#[test]
fn totals_match_the_shared_table() {
    for case in totals_cases().as_array().unwrap() {
        let totals = json_of(&totals_of(&case["turns"]));
        let name = &case["name"];
        for (key, expected) in case["expected"].as_object().unwrap() {
            if key == "cache_hit_percent" {
                continue;
            }
            assert_eq!(&totals[key], expected, "case: {name} / {key}");
        }
        for (key, expected) in case["server_only"].as_object().unwrap() {
            assert_eq!(&totals[key], expected, "case: {name} / {key}");
        }
        // cache % は JS の computeCacheHit と同じ式: read / (prompt + read + write)。
        let percent = totals["cache_read_sum"].as_f64().and_then(|read| {
            let denom =
                totals["cache_prompt_sum"].as_f64()? + read + totals["cache_write_sum"].as_f64()?;
            (denom > 0.0).then(|| (read / denom * 100.0).round() as i64)
        });
        assert_eq!(
            percent.map_or(Value::Null, |p| json!(p)),
            case["expected"]["cache_hit_percent"],
            "case: {name} / cache_hit_percent"
        );
    }
}

#[test]
fn unknown_rows_use_only_the_row_tokens() {
    let known = TurnSummary {
        steps: 3,
        usage: Usage::from_row_tokens(Some(10), Some(2)),
        ..TurnSummary::default()
    };
    let totals = compute_totals([
        TotalsRow::known(&known),
        TotalsRow::unknown(Some(5), Some(1)),
    ]);
    assert_eq!(json_of(&totals)["steps"], Value::Null);
    assert_eq!(json_of(&totals)["turns"], 2);
    assert_eq!(json_of(&totals)["total_tokens"], 18);
}
