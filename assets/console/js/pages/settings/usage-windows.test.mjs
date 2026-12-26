// "Start your 5-hour limit early" on Settings > AI helpers, exercised through the fake DOM.
import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "../../../../../tests/support/fake-dom.mjs";
import { api } from "../../core/api.js";

const { body } = installFakeDom();
const { parseTimes, statusText, usageWindowsRow } = await import("./usage-windows.js");

const row = (name, over = {}) => ({
  name, provider: "claude", reason: null, status: {}, setting: { mode: "off", model: "" }, ...over,
});
const catalog = { models: ["opus", "haiku"].map((model) => ({ model_ref: `claude/${model}`, model, provider: "claude", connections: [{ name: "claude" }] })) };
const labelled = (node, label) => [...node.all("select"), ...node.all("input")].find((item) => item.getAttribute("aria-label") === label);

async function mount(connections, save = async () => { throw new Error("not expected"); }) {
  api.componentsCatalog = async () => catalog;
  api.usageWindows = async () => ({ host_time: "07:00 (UTC+09:00)", connections });
  api.saveUsageWindows = save;
  const node = usageWindowsRow();
  body.replaceChildren(node);
  await flush();
  return node;
}
const submit = async (node) => { await node.all("form")[0].fire("submit", { preventDefault() {} }); await flush(); };

test("times are read loosely and stored in one form", () => {
  assert.deepEqual(parseTimes("12:30, 7:00 07:00"), ["07:00", "12:30"]);
  assert.equal(parseTimes("25:00"), null);
  assert.equal(parseTimes("noon"), null);
  assert.deepEqual(parseTimes(""), []);
});

test("a chosen mode is saved with a small model, and an untouched connection is left out", async () => {
  let sent = null;
  const node = await mount([row("claude"), row("other")], async (value) => { sent = value; return { host_time: "", connections: [] }; });
  const mode = labelled(node, "When to start claude");
  mode.value = "always";
  await mode.fire("change");
  await submit(node);
  assert.deepEqual(sent, { claude: { mode: "always", model: "haiku", times: [], days: [] } });
});

test("set times need a time, and the days that run are sent", async () => {
  let sent = null;
  const setting = { mode: "scheduled", model: "haiku", times: [], days: ["mon", "fri"] };
  const node = await mount([row("claude", { setting })], async (value) => { sent = value; return { host_time: "", connections: [] }; });
  await submit(node);
  assert.equal(sent, null);
  assert.match(node.textContent, /claude: enter times like/);
  labelled(node, "Times for claude").value = "7:00";
  await submit(node);
  assert.deepEqual(sent, { claude: { mode: "scheduled", model: "haiku", times: ["07:00"], days: ["mon", "fri"] } });
});

test("connections that cannot be used are named with the reason", async () => {
  const node = await mount([row("grok", { reason: "provider", provider: "grok" }), row("x", { reason: "provider", provider: "acp" })]);
  assert.match(node.textContent, /Not available: grok \(Grok reports only a weekly limit\), x \(no 5-hour limit is known/);
  assert.equal(node.all("button").filter((item) => item.textContent === "Save").length, 0);
});

test("the status line says why nothing was sent", () => {
  assert.match(statusText({ problem: "exhausted" }, "always"), /weekly limit/);
  assert.match(statusText({ problem: "other" }, "always"), /could not be sent/);
  assert.equal(statusText({ next_at: "2026-12-25T00:00:00Z" }, "off"), "");
});

test("the model comes from the list Chat uses, and a saved one the list lacks is kept", async () => {
  let sent = null;
  const setting = (model) => ({ mode: "always", model });
  const node = await mount([row("claude", { setting: setting("gone") })], async (value) => { sent = value; return { host_time: "", connections: [] }; });
  const trigger = node.all("button").find((item) => item.className.includes("model-select-trigger"));
  assert.match(trigger.textContent, /gone.*Not available/);
  await submit(node);
  assert.equal(sent.claude.model, "gone");
  const again = await mount([row("claude", { setting: setting("haiku") })], async (value) => { sent = value; return { host_time: "", connections: [] }; });
  await again.all("button").find((item) => item.className.includes("model-select-trigger")).click();
  await again.all("button").find((item) => item.getAttribute("role") === "radio" && /opus/i.test(item.textContent)).click();
  await submit(again);
  assert.equal(sent.claude.model, "opus");
});
