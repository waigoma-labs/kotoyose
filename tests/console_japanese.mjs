// The Console in Japanese: what reads a name for its logic must not read the translated one, and texts put together
// from parts join as Japanese does. The table is loaded first, as index.html does.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const context = {};
vm.runInNewContext(readFileSync(new URL("../assets/console/js/lang/ja.js", import.meta.url), "utf8"), context);
globalThis.kotoyoseText = context.kotoyoseText;
const { quotaMeterModel } = await import("../assets/console/js/pages/chat/quota-model.js");
const { usedByText, userNames } = await import("../assets/console/js/pages/secrets/model.js");
const { formatToolStatus } = await import("../assets/console/js/pages/chat/tool-event.js");

test("the quota meter names its window from the provider's name of it", () => {
  const short = (label) => quotaMeterModel([{ label, used_percent: 40 }], "claude/claude-opus-5-5").short;
  assert.deepEqual(["Current session", "5h", "primary", "3p-5h", "Claude & GPT · Session (5h)"].map(short), Array(5).fill("5h"));
  assert.deepEqual(["Current week (all models)", "7d", "secondary", "3p-weekly", "Claude & GPT · Weekly"].map(short), Array(5).fill("週"));
  assert.equal(short("Team · Monthly"), "Monthly");
});

test("what uses a secret is named once", () => {
  assert.equal(userNames(["connections.openai", "mcps.weather"]), "openai, MCP weather");
  assert.equal(usedByText(["connections.openai"]), "使用先: openai");
  assert.equal(usedByText([]), context.kotoyoseText["Not used"]);
});

test("a status is a word in Japanese, and an unknown one stays as it is", () => {
  assert.deepEqual(["succeeded", "in_progress", "odd"].map(formatToolStatus), ["完了", "実行中", "odd"]);
});
