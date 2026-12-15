import assert from "node:assert/strict";
import { test } from "node:test";
import { isUnsupported, pageModels, sourceLines, unsupportedTitle } from "./model-support.js";

test("the page lists the selectable models, then the unsupported ones", () => {
  const catalog = { models: [{ model_ref: "a/x" }], unsupported_models: [{ model_ref: "a/old", supported: false }] };
  assert.deepEqual(pageModels(catalog).map((model) => model.model_ref), ["a/x", "a/old"]);
  assert.deepEqual(pageModels(null), []);
  // A server from before the field has neither list's extras: nothing is unsupported.
  assert.deepEqual(pageModels({ models: [{ model_ref: "a/x" }] }).map(isUnsupported), [false]);
});

test("only an explicit supported:false counts as unsupported", () => {
  assert.equal(isUnsupported({ supported: false }), true);
  assert.equal(isUnsupported({ supported: true }), false);
  assert.equal(isUnsupported({}), false);
  assert.equal(isUnsupported(undefined), false);
});

test("the unsupported title mentions when the model was last seen, if known", () => {
  assert.match(unsupportedTitle({ last_seen: "2026-12-15T10:00:00Z" }), /Last seen/);
  assert.doesNotMatch(unsupportedTitle({}), /Last seen/);
  const gone = unsupportedTitle({ unavailable: { status: 410, reason: "end of life", at: "2026-12-15T10:00:00Z" } });
  assert.match(gone, /HTTP 410 \(end of life\)/);
  assert.match(gone, /24 hours/);
  assert.doesNotMatch(gone, /CLI/);
  assert.match(unsupportedTitle({ unavailable: { status: 404, reason: null, at: "2026-12-15T10:00:00Z" } }), /HTTP 404 /);
});

test("source lines report CLI, bundled, unreachable Children and failures", () => {
  const format = (iso) => `@${iso}`;
  const lines = sourceLines({
    codex: { source: "cli", host: true, count: 9, fetched_at: "T1", error: null },
    cursor: { source: "cli", host: true, count: 1, fetched_at: "T2", error: "CLI timed out listing models" },
    claude: { source: "bundled", host: true, count: 0, fetched_at: null, error: null },
    antigravity: { source: "bundled", host: true, count: 0, fetched_at: null, error: "CLI could not be started" },
    grok: { source: "bundled", host: false, count: 0, fetched_at: null, error: null },
  }, format);
  assert.deepEqual(lines.map((line) => line.provider), ["antigravity", "claude", "codex", "cursor", "grok"]);
  const by = Object.fromEntries(lines.map((line) => [line.provider, line]));
  assert.equal(by.codex.text, "CLI list · 9 models · fetched @T1");
  assert.equal(by.codex.tone, "");
  assert.equal(by.cursor.text, "CLI list · 1 model · fetched @T2 · Last refresh failed: CLI timed out listing models");
  assert.equal(by.cursor.tone, "warning");
  assert.equal(by.claude.text, "Bundled list · CLI list not fetched yet");
  assert.equal(by.antigravity.text, "Bundled list · CLI list unavailable · Last refresh failed: CLI could not be started");
  assert.equal(by.grok.text, "Bundled list · Children are not queried");
  assert.deepEqual(sourceLines(undefined), []);
});
