import assert from "node:assert/strict";
import test from "node:test";

import { quotaGroups, quotaList, quotaMeterModel, selectedConnection, windowApplies } from "./quota-model.js";

const catalog = {
  models: [{ model_ref: "claude/opus", connections: [{ name: "sub", places: ["host"] }, { name: "key", places: ["host"] }] }],
};
const config = { aliases: { flat: { connection: "work" } } };

test("the connection is the one the next message runs on", () => {
  const compose = { mode: "compose", model: "claude/opus", place: "host" };
  assert.equal(selectedConnection(compose, catalog, config), "sub");
  assert.equal(selectedConnection({ ...compose, connection: "key" }, catalog, config), "key");
  assert.equal(selectedConnection({ mode: "alias", alias: "flat" }, catalog, config), "work");
  assert.equal(selectedConnection({ mode: "alias", alias: "composed", model: "claude/opus", place: "host" }, catalog, config), "sub");
  assert.equal(selectedConnection({ ...compose, model: "some-combo" }, catalog, config), null);
});

test("a window of another model does not count", () => {
  for (const [label, model, applies] of [
    ["Current week (all models)", "claude/opus", true],
    ["Current week (Fable)", "claude/opus", false],
    ["Current week (Fable)", "claude/fable-5", true],
    ["Gemini · Weekly", "antigravity/gemini-3-pro", true],
    ["Gemini · Weekly", "antigravity/claude-sonnet", false],
    ["Claude & GPT · Weekly", "antigravity/gemini-3-pro", false],
    ["Claude and GPT models · Weekly", "antigravity/gpt-oss", true],
    ["3p-5h", "antigravity/claude-sonnet", true],
    ["gemini-argon-wtu-5h", "antigravity/gemini-3-pro", false],
    ["Argon · Weekly", "antigravity/gemini-4-argon", true],
    ["Argon · Weekly", "antigravity/gemini-3-pro", false],
    ["7d", "codex/sol", true],
  ]) assert.equal(windowApplies(label, model), applies, `${label} / ${model}`);
});

test("the window closest to its limit is shown", () => {
  const quota = [
    { label: "Current session", used_percent: 40 },
    { label: "Current week (all models)", used_percent: 71.6 },
    { label: "Current week (Fable)", used_percent: 99 },
  ];
  const model = quotaMeterModel(quota, "claude/opus");
  assert.deepEqual([model.percent, model.short, model.tone], [72, "Week", "is-warning"]);
  assert.equal(model.label, "Quota: Weekly (7d) 72% used");
  assert.equal(quotaMeterModel([{ label: "5h", used_percent: 95 }], "codex/sol").short, "5h");
  assert.equal(quotaMeterModel([{ label: "5h", used_percent: 95 }], "codex/sol").tone, "is-critical");
});

test("nothing is shown without a number", () => {
  assert.equal(quotaMeterModel([], "codex/sol"), null);
  assert.equal(quotaMeterModel(undefined, "codex/sol"), null);
  assert.equal(quotaMeterModel([{ label: "5h", used_percent: null }], "codex/sol"), null);
});

test("the usage list: the selected connection first, each quota once, and none that is hidden or empty", () => {
  const quota = (used_percent) => ({ quota: [{ label: "5h", used_percent }] });
  const sub = (id, state, extra = {}) => ({ id, kind: "subscription", state, ...extra });
  const connections = [
    sub("claude", quota(30)), sub("claude-child", quota(30), { quota_from: "claude" }), sub("claude-twin", quota(30)),
    sub("codex", quota(80)), sub("hidden", quota(10), { show_quota: false }), sub("grok", {}), { id: "key", kind: "api_key", state: quota(5) },
  ];
  const shown = (selected) => quotaList(connections, selected).map(({ id, via, selected: on }) => [id, via, on]);
  assert.deepEqual(shown("codex"), [["codex", null, true], ["claude", null, false]]);
  assert.deepEqual(shown("claude-child"), [["claude-child", "claude", true], ["codex", null, false]]);
  assert.deepEqual(shown("hidden"), [["hidden", null, true], ["claude", null, false], ["codex", null, false]], "the one in use shows its own");
  assert.deepEqual(shown(null), [["claude", null, false], ["codex", null, false]]);
  assert.deepEqual(quotaList([], null), []);
  // Two that share one quota, whose own connection is not shown: still one entry.
  const numbers = quota(10);
  const shared = [
    { id: "source", kind: "subscription", show_quota: false, state: numbers },
    { id: "through", kind: "subscription", quota_from: "source", state: numbers },
    { id: "same", kind: "subscription", state: numbers },
  ];
  assert.deepEqual(quotaList(shared, null).map(({ id }) => id), ["through"]);
});

test("usage is grouped by provider, whatever machine a connection runs on", () => {
  const sub = (id, provider, used_percent) => ({ id, provider, kind: "subscription", state: { quota: [{ label: "5h", used_percent }] } });
  const connections = [
    sub("agy-child", "agy-cli", 1), sub("antigravity-cli", "antigravity", 2), sub("claude-child", "claude", 3),
    sub("codex-cli", "codex", 4), sub("claude-cli", "claude", 5), sub("mine", undefined, 6),
  ];
  const shown = quotaGroups(connections, "claude-cli").map(({ provider, entries }) => [provider, entries.map(({ id }) => id)]);
  assert.deepEqual(shown, [
    ["claude", ["claude-cli", "claude-child"]], ["antigravity", ["agy-child", "antigravity-cli"]], ["codex", ["codex-cli"]], ["mine", ["mine"]],
  ]);
});
