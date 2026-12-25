import assert from "node:assert/strict";
import test from "node:test";

import { quotaMeterModel, selectedConnection, windowApplies } from "./quota-model.js";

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
