// Rust (kotoyose-domain/tests/turn_summary.rs) と同じ入力表で、usage 合成・ターン要約・合計の規則を固定する。
// 表は tests/fixtures/turn_summary_tables.json。規則を変えるときは表と Rust 側の試験も一緒に直す。
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import {
  computeCacheHit,
  computeSessionMetrics,
  extractTurnSummary,
  mergeUsage,
} from "./chat-metrics.js";

const tables = JSON.parse(
  await readFile(new URL("../../../../../tests/fixtures/turn_summary_tables.json", import.meta.url), "utf8"),
);

test("mergeUsage matches the shared table", () => {
  for (const item of tables.usage_merge_cases) {
    const merged = item.inputs.reduce((prev, next) => mergeUsage(prev, next), null);
    assert.deepEqual(merged, item.expected, item.name);
  }
});

test("extractTurnSummary matches the shared table", () => {
  for (const item of tables.summary_cases) {
    const turn = { id: 1, tokens_in: item.tokens_in, tokens_out: item.tokens_out, metadata: item.metadata };
    const summary = extractTurnSummary(turn, item.events.map(({ kind, payload }) => ({ kind, payload })));
    assert.deepEqual(
      { steps: summary.stepCount, usage: summary.usage, context_breakdown: summary.contextBreakdown },
      item.expected,
      item.name,
    );
  }
});

test("computeSessionMetrics matches the shared totals table", () => {
  for (const item of tables.totals_cases) {
    const turns = item.turns.map((turn, index) => {
      const base = { id: index + 1, usage: turn.usage };
      if (turn.steps === null) return base;
      const events = Array.from({ length: turn.steps }, () => ({ kind: "tool_call", payload: { type: "tool_call", id: "t" } }));
      return { ...base, events };
    });
    const result = computeSessionMetrics(turns, new Map());
    const expected = item.expected;
    assert.deepEqual(
      {
        turns: result.turnCount,
        steps: result.stepCount,
        total_tokens: result.totalTokens,
        cache_read_sum: result.cachedTokens,
        cache_prompt_sum: result.cachePromptSum,
        cache_write_sum: result.cacheWriteSum,
        cache_hit_percent: result.cacheHitPercent,
      },
      {
        turns: expected.turns,
        steps: expected.steps,
        total_tokens: expected.total_tokens,
        cache_read_sum: expected.cache_read_sum,
        cache_prompt_sum: expected.cache_prompt_sum,
        cache_write_sum: expected.cache_write_sum,
        cache_hit_percent: expected.cache_hit_percent,
      },
      item.name,
    );
    // 表の cache_* の合計から同じ割合が出る (サーバーが返す値を Console がそのまま使える)。
    const hit = computeCacheHit({
      promptSum: expected.cache_prompt_sum,
      cacheReadSum: expected.cache_read_sum,
      cacheWriteSum: expected.cache_write_sum,
    });
    assert.equal(hit ? hit.percent : null, expected.cache_hit_percent, `${item.name} (cache %)`);
  }
});
