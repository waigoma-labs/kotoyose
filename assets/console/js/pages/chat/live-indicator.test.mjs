import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";
import { LIVE_ACTIVITY, buildLiveIndicator, elapsedLabel, liveActivityLabel } from "./live-indicator.js";

const record = (types, approvals = []) => ({ approvals, segments: { items: types.map((type) => ({ type })) } });

test("the activity follows the latest segment, and an undecided approval means waiting for the user", () => {
  assert.equal(liveActivityLabel(record([])), LIVE_ACTIVITY.THINKING);
  assert.equal(liveActivityLabel(record(["text", "thinking"])), LIVE_ACTIVITY.THINKING);
  assert.equal(liveActivityLabel(record(["thinking", "tools"])), LIVE_ACTIVITY.TOOLS);
  assert.equal(liveActivityLabel(record(["tools", "text"])), LIVE_ACTIVITY.WRITING);
  assert.equal(liveActivityLabel(record(["tools"], [{ request_id: "r1" }])), LIVE_ACTIVITY.WAITING);
  assert.equal(liveActivityLabel(record(["tools"], [{ request_id: "r1", decision: "allow_once" }])), LIVE_ACTIVITY.TOOLS);
});

test("elapsed time reads in whole seconds, minutes and hours", () => {
  assert.equal(elapsedLabel(0), "0s");
  assert.equal(elapsedLabel(8_900), "8s");
  assert.equal(elapsedLabel(65_000), "1m 05s");
  assert.equal(elapsedLabel(3_720_000), "1h 02m");
});

test("the indicator ticks from the turn start and stops its clock", () => {
  installFakeDom();
  let clock = 10_000;
  let tick = null;
  let cleared = 0;
  const indicator = buildLiveIndicator({
    now: () => clock,
    setInterval: (fn) => { tick = fn; return 7; },
    clearInterval: (id) => { if (id === 7) cleared += 1; },
  });
  indicator.sync({ startedAt: 4_000, approvals: [], segments: { items: [{ type: "tools" }] } });
  assert.equal(indicator.node.textContent, "Running tools6s");
  clock = 70_000;
  tick();
  assert.ok(indicator.node.textContent.endsWith("1m 06s"));
  indicator.sync({ startedAt: 4_000, approvals: [{ request_id: "q" }], segments: { items: [] } });
  assert.ok(indicator.node.classList.contains("is-waiting"));
  indicator.stop();
  assert.equal(cleared, 1);
});
