import assert from "node:assert/strict";
import { test } from "node:test";
import { ageLabel, childUpdateRows, fetchButtonState, summaryLine } from "./updates-model.js";

const NOW = Date.parse("2026-12-14T03:00:00Z");
const view = (overrides = {}) => ({
  host_version: "2.5.2", auto_fetch: true, running: false,
  platforms: [
    { platform: "windows-x64", published_version: "2.5.2", status: "current", last_attempt_at: "2026-12-14T02:57:00Z", last_error: null },
    { platform: "linux-x64", published_version: "2.5.1", status: "older", last_attempt_at: "2026-12-14T02:00:00Z", last_error: "The release was not found." },
    { platform: "linux-arm64", published_version: null, status: "missing", last_attempt_at: null, last_error: null },
  ],
  ...overrides,
});

test("ageLabel is short and tolerant", () => {
  assert.equal(ageLabel(null, NOW), "");
  assert.equal(ageLabel("not a date", NOW), "");
  assert.equal(ageLabel("2026-12-14T02:59:40Z", NOW), "just now");
  assert.equal(ageLabel("2026-12-14T02:57:00Z", NOW), "3 min ago");
  assert.equal(ageLabel("2026-12-14T00:00:00Z", NOW), "3 hr ago");
  assert.equal(ageLabel("2026-12-10T00:00:00Z", NOW), "4 days ago");
  assert.equal(ageLabel("2026-12-14T03:05:00Z", NOW), "just now");
});

test("rows pair each platform's published version with the host version", () => {
  const rows = childUpdateRows(view(), NOW);
  assert.deepEqual(rows.map((r) => [r.label, r.published, r.chip.label, r.chip.tone]), [
    ["Windows x64", "v2.5.2", "Up to date", "positive"],
    ["Linux x64", "v2.5.1", "Behind host", "warning"],
    ["Linux arm64", "Not published", "Missing", ""],
  ]);
  assert.equal(rows[0].attempt, "tried 3 min ago");
  assert.equal(rows[0].error, null);
  assert.equal(rows[1].error, "The release was not found.");
  assert.equal(rows[2].attempt, "");
});

test("a newer publication is shown as ahead, not as an error", () => {
  const rows = childUpdateRows(view({ platforms: [{ platform: "linux-x64", published_version: "2.6.0", status: "newer" }] }), NOW);
  assert.deepEqual([rows[0].chip.label, rows[0].chip.tone], ["Ahead of host", "warning"]);
});

test("unknown platforms and statuses degrade to plain text", () => {
  const rows = childUpdateRows(view({ platforms: [{ platform: "freebsd-x64", status: "odd" }] }), NOW);
  assert.equal(rows[0].label, "freebsd-x64");
  assert.equal(rows[0].chip.label, "odd");
  assert.deepEqual(childUpdateRows({}, NOW), []);
  assert.deepEqual(childUpdateRows(null, NOW), []);
});

test("summary names the host version and whether fetching is automatic", () => {
  assert.equal(summaryLine(view()), "Host v2.5.2 · fetched automatically at startup");
  assert.equal(summaryLine(view({ auto_fetch: false })), "Host v2.5.2 · automatic fetch is off; use the button or publish by hand");
  assert.equal(summaryLine(null), "");
});

test("fetch button shows the running state and blocks a second click", () => {
  assert.deepEqual(fetchButtonState(view(), false), { label: "Fetch from release", disabled: false });
  assert.deepEqual(fetchButtonState(view({ running: true }), false), { label: "Fetching…", disabled: true });
  assert.deepEqual(fetchButtonState(view(), true), { label: "Fetching…", disabled: true });
});
