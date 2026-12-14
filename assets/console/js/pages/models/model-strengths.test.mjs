import assert from "node:assert/strict";
import { test } from "node:test";
import { categories, isStale, measurementText, strengthsBody } from "./model-strengths.js";

const NOW = new Date("2026-12-14T00:00:00Z");
const original = {
  scores: { review: 5 }, measured_by: "suite:core-v1", measured_at: "2026-12-01T00:00:00Z", samples: 12,
};

test("unchanged scores keep who measured them", () => {
  assert.deepEqual(strengthsBody({ review: 5 }, original, NOW), original);
});

test("a hand edit becomes a manual measurement", () => {
  assert.deepEqual(strengthsBody({ review: 4 }, original, NOW),
    { scores: { review: 4 }, measured_by: "manual", measured_at: NOW.toISOString() });
});

test("clearing every score removes strengths", () => {
  assert.equal(strengthsBody({}, original, NOW), null);
  assert.equal(strengthsBody({}, null, NOW), null);
});

test("a first score on a model without strengths is manual", () => {
  assert.deepEqual(strengthsBody({ ui: 3 }, null, NOW),
    { scores: { ui: 3 }, measured_by: "manual", measured_at: NOW.toISOString() });
});

test("scores older than 90 days are stale", () => {
  const ago = (days) => ({ scores: { ui: 1 }, measured_at: new Date(NOW - days * 86400000).toISOString() });
  assert.equal(isStale(ago(91), NOW), true);
  assert.equal(isStale(ago(89), NOW), false);
  assert.equal(isStale({ scores: { ui: 1 } }, NOW), false);
  assert.equal(isStale(null, NOW), false);
});

test("extra categories follow the standard ones", () => {
  assert.deepEqual(categories({ scores: { ui: 3, writing: 4, review: 5 } }),
    ["implementation", "review", "research", "ui", "writing"]);
  assert.deepEqual(categories(null), ["implementation", "review", "research", "ui"]);
});

test("an unparsable measured_at is never stale and does not throw", () => {
  assert.equal(isStale({ scores: { ui: 1 }, measured_at: "2026-13-45T99:99:99Z" }, NOW), false);
});

test("the measurement line shows the stored date, tolerates odd timestamps and flags staleness", () => {
  assert.equal(measurementText(original, NOW), "Measured 2026-12-01 · suite:core-v1 · 12 tasks");
  assert.equal(measurementText({ scores: { ui: 1 }, measured_at: "2026-12-14T01:00:00+09:00", measured_by: "manual" }, NOW),
    "Measured 2026-12-14 · manual");
  assert.equal(measurementText({ scores: { ui: 1 }, measured_at: "2026-13-45T99:99:99Z" }, NOW), "Measured 2026-13-45");
  assert.equal(measurementText({ scores: { ui: 1 }, measured_at: "2026-01-01T00:00:00Z", measured_by: "manual" }, NOW),
    "Measured 2026-01-01 · manual · Stale");
});

test("the measurement line tells scores without a record from no scores at all", () => {
  assert.equal(measurementText({ scores: { ui: 1 } }, NOW), "No measurement recorded.");
  assert.equal(measurementText(null, NOW), "Not measured.");
  assert.equal(measurementText({ scores: { ui: 1 }, measured_by: "manual" }, NOW), "Source: manual");
  assert.equal(measurementText({ scores: { ui: 1 }, measured_by: "manual", samples: 3 }, NOW), "Source: manual · 3 tasks");
});
