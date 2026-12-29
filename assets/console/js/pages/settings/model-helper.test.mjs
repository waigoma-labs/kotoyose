// An AI helper's row on Settings > AI helpers, exercised through the fake DOM.

import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "../../../../../tests/support/fake-dom.mjs";
import { api } from "../../core/api.js";

installFakeDom();
const { modelHelperRow } = await import("./model-helper.js");
const { leftOutDetails } = await import("./model-candidates.js");
const { IMPORTS, PERMISSIONS, TITLES } = await import("./helpers.js");

const connection = (name, eligible, reason = null) => ({ name, driver: "claude", data_policy: "no_training", on: "local", eligible, reason });

/** A GET-shaped response; `over` replaces top-level fields. */
const settings = (over = {}) => ({
  enabled: true,
  max_per_hour: 60,
  parent_window_seconds: 90,
  candidates: [{ connection: "claude-local", model: "claude-haiku-4-5" }],
  bounds: { max_candidates: 3, max_per_hour: { min: 1, max: 600 }, model_max_chars: 200, parent_window_seconds: { min: 30, max: 300 } },
  connections: [connection("claude-local", true), connection("claude-bridge", false, "bridge"), connection("child-win", false, "child")],
  counters: { calls: 4, successes: 3, last_error: "timeout" },
  ...over,
});

const labelled = (node, tag, label) => node.all(tag).filter((item) => item.getAttribute("aria-label") === label);
const buttonOf = (node, label) => node.all("button").find((item) => item.textContent === label);
const alertOf = (node) => node.all("p").find((item) => item.getAttribute("role") === "alert").textContent;
const noteOf = (node) => node.all("p").filter((item) => item.getAttribute("role") === "status").at(-1).textContent;
const switchOf = (node) => node.all("button").find((item) => item.getAttribute("role") === "switch");
const panelOf = (node) => node.all("div").find((item) => item.className === "setting-panel");
const opener = (row) => row.all("button").find((node) => /^(Open|Close): /.test(node.getAttribute("aria-label") ?? ""));
const isOn = (node) => switchOf(node).getAttribute("aria-checked") === "true";
const rowSelects = (node) => labelled(node, "select", "Connection");
const rowModels = (node) => labelled(node, "input", "Model");
const hourly = (node) => labelled(node, "input", "Calls per hour")[0];
const type = async (input, value) => { input.value = value; await input.fire("change"); await flush(); };

/** Mounts a helper's row; `bodies` are the saves it sent, and `state` is what the server holds. */
async function mount(t, { data = settings(), catalog = null, helper = TITLES, load = null, save = null } = {}) {
  const { body } = installFakeDom();
  const bodies = [];
  let state = data;
  t.mock.method(api, "componentsCatalog", async () => { if (!catalog) throw new Error("no catalog"); return catalog; });
  const node = modelHelperRow({
    ...helper,
    load: load ?? (async () => state),
    save: save ?? (async (sent) => { bodies.push(sent); state = { ...state, ...sent }; return state; }),
  });
  body.append(node);
  await flush();
  return { node, bodies };
}

test("a working helper is closed and names its model; open, it says what it sends, what it costs and how it did", async (t) => {
  const { node } = await mount(t);
  assert.equal(isOn(node), true);
  assert.match(node.textContent, /^Name chats automaticallyHaiku 4\.5 · 1 short call per new chat/);
  assert.equal(panelOf(node).hidden, true);
  await opener(node).click();
  assert.equal(panelOf(node).hidden, false);
  assert.equal(rowSelects(node)[0].value, "claude-local");
  assert.equal(rowModels(node)[0].value, "claude-haiku-4-5");
  assert.match(node.textContent, /SendsFirst message and reply/);
  assert.match(node.textContent, /Cost1 short call per new chat/);
  assert.match(node.textContent, /4 calls, 3 worked · Last problem: timeout/);
  assert.match(node.textContent, /Why 2 connections are not offered/);
});

test("on without a model does nothing, so it says Needs a model", async (t) => {
  const { node, bodies } = await mount(t, { data: settings({ candidates: [] }) });
  assert.match(node.textContent, /^Name chats automaticallyNeeds a model · /);
  assert.equal(panelOf(node).hidden, true);
  await buttonOf(node, "Needs a model").click();
  assert.equal(panelOf(node).hidden, false);
  assert.equal(opener(node).getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, rowModels(node)[0]);
  await type(rowModels(node)[0], " small ");
  assert.deepEqual(bodies, [{ enabled: true, max_per_hour: 60, candidates: [{ connection: "claude-local", model: "small" }] }]);
  assert.equal(buttonOf(node, "Needs a model"), undefined);
  assert.equal(noteOf(node), "Saved.");
});

test("the switch saves at once; turned on without a model it asks for one", async (t) => {
  const { node, bodies } = await mount(t, { data: settings({ enabled: false, candidates: [] }) });
  assert.equal(isOn(node), false);
  assert.equal(panelOf(node).hidden, true);
  await switchOf(node).click();
  await flush();
  assert.equal(bodies[0].enabled, true);
  assert.ok(buttonOf(node, "Needs a model"));
  assert.equal(panelOf(node).hidden, false);
  assert.equal(document.activeElement, rowModels(node)[0]);
  await switchOf(node).click();
  await flush();
  assert.equal(bodies[1].enabled, false);
  assert.equal(isOn(node), false);
});

test("a refused save shows the server's message, and the switch stays where it was", async (t) => {
  const { node } = await mount(t, { save: async () => { throw new Error("candidates[0]: connection cannot be used (bridge)"); } });
  await switchOf(node).click();
  await flush();
  assert.equal(alertOf(node), "candidates[0]: connection cannot be used (bridge)");
  assert.equal(switchOf(node).getAttribute("aria-checked"), "true");
});

test("backup models are added up to three, and an unfinished one is not saved", async (t) => {
  const { node, bodies } = await mount(t);
  const add = buttonOf(node, "+ Backup");
  assert.equal(buttonOf(node, "Remove").hidden, true, "the only model is not removed: the switch turns the helper off");
  await add.click();
  assert.deepEqual(bodies, []);
  assert.equal(rowSelects(node)[1].value, "claude-local", "a new row starts on a connection that can do it");
  await type(rowModels(node)[1], "b");
  await add.click();
  assert.equal(add.hidden, true, "at most three");
  assert.deepEqual(bodies.at(-1).candidates.map(({ model }) => model), ["claude-haiku-4-5", "b"]);
  await node.all("button").filter((item) => item.textContent === "Remove")[0].click();
  await flush();
  assert.deepEqual(bodies.at(-1).candidates.map(({ model }) => model), ["b"]);
});

test("changes made while a save is under way go in one more save", async (t) => {
  const sent = [];
  const finish = [];
  const { node } = await mount(t, { save: (body) => { sent.push(body); return new Promise((resolve) => finish.push(() => resolve({ ...settings(), ...body }))); } });
  await Promise.all([hourly(node)].map((input) => { input.value = "30"; void input.fire("change"); }));
  rowModels(node)[0].value = "b";
  void rowModels(node)[0].fire("change");
  void switchOf(node).click();
  assert.equal(sent.length, 1);
  finish[0]();
  await flush();
  assert.deepEqual(sent.slice(1), [{ enabled: false, max_per_hour: 30, candidates: [{ connection: "claude-local", model: "b" }] }]);
  finish[1]();
  await flush();
  assert.equal(isOn(node), false);
});

test("a number outside the bounds is refused without a request", async (t) => {
  const { node, bodies } = await mount(t, { helper: PERMISSIONS });
  for (const value of ["0", "601", "1.5", "abc"]) {
    await type(hourly(node), value);
    assert.equal(alertOf(node), "Calls per hour: enter a whole number from 1 to 600.");
  }
  await type(hourly(node), "50");
  const wait = labelled(node, "input", "Wait for the parent agent (seconds)")[0];
  bodies.length = 0;
  for (const value of ["1", "29", "301", "-1", ""]) {
    await type(wait, value);
    assert.equal(alertOf(node), "Wait for the parent agent: enter 0, or a whole number from 30 to 300.");
  }
  assert.deepEqual(bodies, []);
  await type(wait, "0");
  assert.equal(alertOf(node), "");
  assert.equal(bodies[0].parent_window_seconds, 0);
});

test("a failed load shows the error with Retry in its row", async (t) => {
  let calls = 0;
  const { node } = await mount(t, { load: async () => { calls += 1; if (calls === 1) throw new Error("boom"); return settings(); } });
  assert.equal(alertOf(node), "Could not load the setting: boom");
  await buttonOf(node, "Retry").click();
  await flush();
  assert.equal(isOn(node), true);
  assert.equal(alertOf(node), "");
});

test("connections that cannot do it stay listed with the reason, also a saved one that is gone", async (t) => {
  const { node } = await mount(t, { data: settings({ candidates: [{ connection: "claude-bridge", model: "x" }, { connection: "gone", model: "y" }] }) });
  const [first, second] = rowSelects(node);
  assert.equal(first.value, "claude-bridge");
  assert.equal(second.value, "gone");
  const option = (select, value) => select.all("option").find((item) => item.getAttribute("value") === value);
  assert.equal(option(second, "gone").textContent, "gone (not found)");
  assert.equal(option(first, "claude-bridge").getAttribute("disabled"), "");
  assert.equal(option(first, "child-win").textContent, "child-win (runs on another computer)");
  assert.equal(option(first, "claude-local").getAttribute("disabled"), null);
});

test("without a connection that can do it, the row says where to connect one", async (t) => {
  const { node } = await mount(t, { data: settings({ candidates: [], connections: [connection("codex", false, "driver")] }) });
  await buttonOf(node, "Needs a model").click();
  assert.equal(node.all("a").find((item) => item.getAttribute("href") === "#/providers").textContent, "Connect Claude Code or an API key");
});

test("the PUT goes to the title-generation path with the body, and a 422 surfaces its detail", async () => {
  const prevFetch = globalThis.fetch;
  const calls = [];
  globalThis.fetch = async (path, init = {}) => {
    calls.push({ path, method: init.method, body: init.body, header: init.headers?.["X-Kotoyose-Admin"] });
    return {
      status: 422,
      ok: false,
      text: async () => JSON.stringify({ detail: "max_per_hour: out of range" }),
    };
  };
  try {
    await assert.rejects(
      () => api.saveTitleGenerationSettings({ enabled: true, max_per_hour: 0, candidates: [] }),
      (error) => error.message === "max_per_hour: out of range",
    );
    assert.deepEqual(calls, [{
      path: "/admin/settings/title-generation",
      method: "PUT",
      body: JSON.stringify({ enabled: true, max_per_hour: 0, candidates: [] }),
      header: "1",
    }]);
  } finally {
    globalThis.fetch = prevFetch;
  }
});

const CATALOG = ({ models: [
  { model_ref: "claude/claude-haiku-5-5", provider: "claude", model: "claude-haiku-5-5",
    connections: [{ name: "child-win" }, { name: "claude-local" }], connection_options: ["child-win", "claude-local", "claude-spare"] },
  { model_ref: "nvidia/small", provider: "nvidia", model: "small", connections: [{ name: "nvidia-key" }], connection_options: ["nvidia-key"] },
  { model_ref: "codex/fast", provider: "codex", model: "fast", connections: [{ name: "child-win" }], connection_options: ["child-win"] },
] });
const CONNECTIONS = [connection("claude-local", true), connection("claude-spare", true), connection("nvidia-key", true), connection("child-win", false, "child")];
const pickers = (node) => node.all("button").filter((item) => item.className.includes("model-select-trigger"));
const openList = (node) => node.all("div").find((item) => item.className.includes("model-select-popup"));
/** Every model the open list offers: a search opens its folded groups. */
async function search(node, text) {
  const box = openList(node).all("input")[0];
  box.value = text;
  await box.fire("input");
  return openList(node);
}
const pick = async (node, index, label) => {
  await pickers(node)[index].click();
  const menu = await search(node, label);
  const choice = menu.all("button").find((item) => item.textContent.includes(label));
  assert.ok(choice, `${label} is offered`);
  await choice.click();
};

test("a picked model brings its connection, and is saved at once", async (t) => {
  const { node, bodies } = await mount(t, { catalog: CATALOG, data: settings({ candidates: [], connections: CONNECTIONS }) });
  await buttonOf(node, "Needs a model").click();
  assert.equal(rowSelects(node)[0].hidden, true, "no connection to choose before a model");
  await pickers(node)[0].click();
  assert.match(openList(node).textContent, /Claude/, "grouped by provider, as in Chat");
  assert.doesNotMatch((await search(node, "fast")).all("button").map((item) => item.textContent).join(), /fast/, "a model that only an unusable connection runs is not offered");
  await pickers(node)[0].click();
  await pick(node, 0, "Haiku 5.5");
  await flush();
  assert.equal(rowModels(node)[0].hidden, true);
  assert.deepEqual(rowSelects(node)[0].all("option").map((item) => item.textContent), ["claude-local", "claude-spare"]);
  assert.deepEqual(bodies.at(-1).candidates, [{ connection: "claude-local", model: "claude-haiku-5-5" }]);
  assert.equal(bodies.length, 1);
  await pick(node, 0, "small");
  await flush();
  assert.deepEqual(bodies.at(-1).candidates, [{ connection: "nvidia-key", model: "small" }]);
});

test("Other takes any id, and nothing is saved until one is typed", async (t) => {
  const { node, bodies } = await mount(t, { catalog: CATALOG, data: settings({ connections: CONNECTIONS, candidates: [{ connection: "claude-local", model: "my-model" }] }) });
  assert.match(pickers(node)[0].textContent, /Other/);
  assert.equal(rowModels(node)[0].value, "my-model");
  await pick(node, 0, "Haiku 5.5");
  await flush();
  await pick(node, 0, "Other");
  await flush();
  assert.equal(rowModels(node)[0].hidden, false);
  assert.equal(rowModels(node)[0].value, "");
  assert.equal(bodies.length, 1);
  assert.equal(rowSelects(node)[0].all("option").length, 4, "every connection again");
});

test("a model with effort steps offers them, and the choice is saved with the model", async (t) => {
  const catalog = { ...CATALOG, models: CATALOG.models.map((item) => item.model === "claude-haiku-5-5" ? { ...item, efforts: ["low", "high"] } : item) };
  const { node, bodies } = await mount(t, { catalog, data: settings({ connections: CONNECTIONS, candidates: [{ connection: "claude-local", model: "claude-haiku-5-5", effort: "low" }] }) });
  const [effort] = labelled(node, "select", "Effort");
  assert.match(node.textContent, /Haiku 5\.5 Low · /);
  assert.deepEqual(effort.all("option").map((item) => item.textContent), ["Default effort", "Low", "High"]);
  await type(effort, "high");
  assert.deepEqual(bodies.at(-1).candidates, [{ connection: "claude-local", model: "claude-haiku-5-5", effort: "high" }]);
  await pick(node, 0, "small");
  await flush();
  assert.equal(effort.hidden, true, "this model has no steps");
  assert.deepEqual(bodies.at(-1).candidates, [{ connection: "nvidia-key", model: "small" }]);
});

test("connections missing from the model list are explained once per reason", () => {
  const node = leftOutDetails([
    connection("claude-local", true), connection("codex", false, "driver"),
    connection("grok", false, "driver"), connection("child-win", false, "child"),
  ]);
  assert.match(node.textContent, /Why 3 connections are not offered/);
  assert.match(node.textContent, /codex, grok — Codex and tools that connect over ACP/);
  assert.match(node.textContent, /child-win — it runs on another computer/);
  assert.equal(leftOutDetails([connection("claude-local", true)]), null);
});

test("the AI check of sources shows all it is told, and sends only what was changed", async (t) => {
  const prompt = { before: "FIRST", instructions: "Default text", after: "LAST", default_instructions: "Default text" };
  const { node, bodies } = await mount(t, { helper: IMPORTS, data: settings({ language: "en", prompt }) });
  const [text] = labelled(node, "textarea", "Your instructions");
  assert.match(node.textContent.replaceAll("\n", " "), /FIRST +Default text +LAST/);
  assert.match(node.textContent, /Can miss things/, "never folded away");
  assert.equal(buttonOf(node, "Save").hidden, true, "nothing to save yet");
  assert.equal(text.value, "Default text");
  assert.equal(buttonOf(node, "Use default").hidden, true);
  text.value = "My text";
  await text.fire("input");
  // Choosing the language saves at once and leaves what is being typed.
  await type(labelled(node, "select", "Answer in")[0], "ja");
  assert.equal(bodies.at(-1).language, "ja");
  assert.equal("instructions" in bodies.at(-1), false);
  assert.equal(text.value, "My text");
  await buttonOf(node, "Save").click();
  await flush();
  assert.equal(bodies.at(-1).instructions, "My text");
  assert.equal("language" in bodies.at(-1), false);
});
