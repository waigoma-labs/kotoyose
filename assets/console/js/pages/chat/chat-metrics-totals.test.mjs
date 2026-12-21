// The status bar's totals: the server's `totals` plus only the turns it does not hold (running, just finished, live).
import assert from "node:assert/strict";
import { test } from "node:test";
import { computeSessionMetrics } from "./chat-metrics.js";

const summary = (steps, usage, context_breakdown = null) => ({ v: 1, steps, usage, context_breakdown });
const stored = (id, over = {}) => ({
  id, status: "completed", in_totals: true,
  turn_summary: summary(2, { prompt_tokens: 100, completion_tokens: 10, cache_read_tokens: 50, cache_write_tokens: 5 }),
  ...over,
});
const totals = {
  turns: 10, steps: 20, total_tokens: 1650, cache_prompt_sum: 1000, cache_read_sum: 500, cache_write_sum: 50,
};

test("turns the server totals hold are not added again", () => {
  const metrics = computeSessionMetrics([stored(9), stored(10)], new Map(), { totals });
  assert.equal(metrics.turnCount, 10);
  assert.equal(metrics.stepCount, 20);
  assert.equal(metrics.totalTokens, 1650);
  assert.equal(metrics.cachedTokens, 500);
  assert.equal(metrics.cacheHitPercent, Math.round((500 / (1000 + 500 + 50)) * 100));
});

test("a turn not in the totals (just finished, running) is added on top, once", () => {
  const live = { id: 11, status: "completed", turn_summary: stored(11).turn_summary, in_totals: false };
  const metrics = computeSessionMetrics([stored(10), live], new Map(), { totals });
  assert.equal(metrics.turnCount, 11);
  assert.equal(metrics.stepCount, 22);
  assert.equal(metrics.totalTokens, 1650 + 100 + 10 + 50 + 5);
  assert.equal(metrics.cachedTokens, 550);
  assert.equal(metrics.cachePromptSum, 1100);
  assert.equal(metrics.cacheWriteSum, 55);
});

test("a live turn (a record, not stored) counts from its events and usage", () => {
  const record = { usage: { prompt_tokens: 7, completion_tokens: 3 }, eventLog: [{ kind: "tool_call", payload: { type: "tool_call", id: "a" } }], status: "running" };
  const metrics = computeSessionMetrics([stored(10), { id: 11, _turnRecord: record }], new Map(), { totals });
  assert.equal(metrics.turnCount, 11);
  assert.equal(metrics.stepCount, 21);
  assert.equal(metrics.totalTokens, 1660);
  assert.equal(metrics.cachedTokens, 500, "no cache figure on that turn: the sum does not move");
});

test("server totals with unknown steps keep steps unknown", () => {
  const metrics = computeSessionMetrics([stored(10)], new Map(), { totals: { ...totals, steps: null } });
  assert.equal(metrics.stepsKnown, false);
  assert.equal(metrics.stepCount, null);
});

test("without totals every turn given is counted", () => {
  const metrics = computeSessionMetrics([stored(1), stored(2)], new Map());
  assert.equal(metrics.turnCount, 2);
  assert.equal(metrics.stepCount, 4);
  assert.equal(metrics.totalTokens, 330);
});

test("a finished turn without a server summary has unknown steps, never 0", () => {
  const bare = { id: 5, status: "completed", in_totals: false, tokens_in: 1, tokens_out: 1 };
  const metrics = computeSessionMetrics([bare], new Map());
  assert.equal(metrics.stepsKnown, false);
  assert.equal(metrics.stepCount, null);
  assert.equal(metrics.turnSummaries[0].stepCount, 0, "the per-turn count is not shown as a step total");
});

test("a turn's summary gives its steps, usage and context breakdown without any events", () => {
  const breakdown = { system_prompt_tokens: 10, skills_tokens: 5, sandbox_tokens: 1 };
  const turn = stored(3, { turn_summary: summary(3, { prompt_tokens: 5, completion_tokens: 1, context_tokens: 400, context_window: 1000 }, breakdown) });
  const metrics = computeSessionMetrics([turn], new Map());
  assert.equal(metrics.stepCount, 3);
  assert.equal(metrics.context.percent, 40);
  assert.equal(metrics.breakdown.available, true);
  assert.equal(metrics.breakdown.remainder, 400 - 16);
});

test("the context follows the newest loaded turn even when the totals hold it", () => {
  const older = stored(1, { turn_summary: summary(1, { context_tokens: 100, context_window: 1000 }) });
  const newer = stored(2, { turn_summary: summary(1, { context_tokens: 900, context_window: 1000 }) });
  assert.equal(computeSessionMetrics([older, newer], new Map(), { totals }).context.percent, 90);
});
