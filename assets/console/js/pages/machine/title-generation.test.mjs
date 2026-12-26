// The "Conversation titles" card on Settings > Automation, exercised through the fake DOM.

import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "../../../../../tests/support/fake-dom.mjs";
import { api } from "../../core/api.js";

const card = () => import("./title-generation.js");

const connection = (name, eligible, reason = null) => ({
  name, driver: "claude", data_policy: "no_training", on: "local", eligible, reason,
});

/** A GET-shaped response; `over` replaces top-level fields. */
function settings(over = {}) {
  return {
    enabled: true,
    max_per_hour: 60,
    candidates: [{ connection: "claude-local", model: "claude-haiku-4-5" }],
    configured: true,
    default: { enabled: true, max_per_hour: 60, candidates: [] },
    bounds: { max_candidates: 3, max_per_hour: { min: 1, max: 600 }, model_max_chars: 200 },
    connections: [
      connection("claude-local", true),
      connection("claude-bridge", false, "bridge"),
      connection("child-win", false, "child"),
    ],
    counters: {
      calls: 4, successes: 3, failures: { timeout: 1 }, last_error: "timeout",
      skipped: {}, cooled: {}, input_tokens: 0, output_tokens: 0,
    },
    ...over,
  };
}

const EXPLAIN = [
  "The first request and reply of each new conversation (up to 1,000 characters each, attachments removed, secrets masked) are sent to the selected model.",
  "Models whose connection may use data for training are skipped for conversations on connections that do not.",
  "Subscription connections count against your plan's usage.",
  "No title is generated until you add a model.",
];

const labelled = (node, tag, label) => node.all(tag).filter((item) => item.getAttribute("aria-label") === label);
const buttonOf = (node, label) => node.all("button").find((item) => item.textContent === label);
const alertOf = (node) => node.all("p").find((item) => item.getAttribute("role") === "alert");
const noteOf = (node) => node.all("p").find((item) => item.getAttribute("role") === "status" && item.textContent);
const checkboxOf = (node) => node.all("input").find((item) => item.getAttribute("type") === "checkbox");
const formOf = (node) => node.all("form")[0];
const rowSelects = (node) => labelled(node, "select", "Connection");
const rowModels = (node) => labelled(node, "input", "Model");
const perHourOf = (node) => labelled(node, "input", "Titles per hour")[0];
const optionsOf = (select) => select.all("option");

/** Mounts the card with the given API stand-ins. Call `restore()` in a `finally`. */
async function mount({ catalog = async () => { throw new Error("no catalog"); }, load = async () => settings(), save = async (body) => ({ ...settings(), ...body, status: "ok" }) }) {
  const { body } = installFakeDom();
  const original = { load: api.titleGenerationSettings, save: api.saveTitleGenerationSettings, catalog: api.componentsCatalog };
  api.titleGenerationSettings = load;
  api.componentsCatalog = catalog;
  api.saveTitleGenerationSettings = save;
  const restore = () => Object.assign(api, {
    titleGenerationSettings: original.load,
    saveTitleGenerationSettings: original.save,
    componentsCatalog: original.catalog,
  });
  const { titleGenerationCard } = await card();
  const node = titleGenerationCard();
  body.append(node);
  await flush();
  return { node, restore };
}

async function submit(node) {
  await formOf(node).fire("submit", { preventDefault() {} });
  await flush();
}

test("the card shows the saved settings, the counters and the notes", async () => {
  const env = await mount({ load: async () => settings() });
  try {
    const node = env.node;
    assert.equal(node.getAttribute("aria-label"), "Conversation titles setting");
    assert.equal(checkboxOf(node).checked, true);
    assert.equal(perHourOf(node).value, "60");
    assert.equal(rowSelects(node).length, 1);
    assert.equal(rowSelects(node)[0].value, "claude-local");
    assert.equal(rowModels(node)[0].value, "claude-haiku-4-5");
    assert.match(node.textContent, /Calls: 4 · Successes: 3 · Last error: timeout/);
    const notes = node.all("p").filter((item) => item.className === "hint").map((item) => item.textContent);
    assert.deepEqual(notes.filter((text) => EXPLAIN.includes(text)), EXPLAIN);
    assert.match(node.textContent, /Why 2 connections are not offered/);
  } finally {
    env.restore();
  }
});

test("a row is added and removed, and the third row turns the add button off", async () => {
  const env = await mount({
    load: async () => settings({
      candidates: [
        { connection: "claude-local", model: "a" },
        { connection: "claude-local", model: "b" },
      ],
    }),
  });
  try {
    const node = env.node;
    assert.equal(buttonOf(node, "Add model").disabled, false);
    await buttonOf(node, "Add model").click();
    await flush();
    assert.equal(rowSelects(node).length, 3);
    assert.equal(buttonOf(node, "Add model").disabled, true, "at most three candidates");
    await buttonOf(node, "Remove").click();
    await flush();
    assert.equal(rowSelects(node).length, 2);
    assert.equal(buttonOf(node, "Add model").disabled, false);
  } finally {
    env.restore();
  }
});

test("only eligible connections can be picked; the others show their reason", async () => {
  const env = await mount({ load: async () => settings({ candidates: [] }) });
  try {
    const node = env.node;
    await buttonOf(node, "Add model").click();
    await flush();
    const select = rowSelects(node)[0];
    const options = optionsOf(select);
    const byValue = (value) => options.find((item) => item.getAttribute("value") === value);
    assert.equal(byValue("claude-local").getAttribute("disabled"), null);
    assert.equal(byValue("claude-bridge").getAttribute("disabled"), "");
    assert.equal(byValue("claude-bridge").textContent, "claude-bridge (bridge connection)");
    assert.equal(byValue("child-win").getAttribute("disabled"), "");
    assert.equal(byValue("child-win").textContent, "child-win (runs on a child)");
    assert.equal(select.value, "claude-local", "a new row starts on an eligible connection");
  } finally {
    env.restore();
  }
});

test("driver and auth reasons read as plain sentences", async () => {
  const env = await mount({
    load: async () => settings({
      candidates: [],
      connections: [connection("claude-local", true), connection("codex-cli", false, "driver"), connection("odd-auth", false, "auth")],
    }),
  });
  try {
    await buttonOf(env.node, "Add model").click();
    await flush();
    const texts = optionsOf(rowSelects(env.node)[0]).map((item) => item.textContent);
    assert.ok(texts.includes("codex-cli (codex / ACP not supported)"));
    assert.ok(texts.includes("odd-auth (unsupported auth for this driver)"));
  } finally {
    env.restore();
  }
});

test("a row with an empty model is refused, naming the row, without a request", async () => {
  let saves = 0;
  const env = await mount({
    load: async () => settings({ candidates: [{ connection: "claude-local", model: "a" }, { connection: "claude-local", model: "b" }] }),
    save: async () => { saves += 1; return settings(); },
  });
  try {
    const node = env.node;
    rowModels(node)[1].value = "   ";
    await submit(node);
    assert.equal(alertOf(node).textContent, "Row 2: choose a model.");
    assert.equal(saves, 0);
    assert.equal(buttonOf(node, "Save").disabled, false);
  } finally {
    env.restore();
  }
});

test("a saved connection that is no longer eligible or no longer exists stays shown, disabled", async () => {
  const env = await mount({
    load: async () => settings({
      candidates: [
        { connection: "claude-bridge", model: "x" },
        { connection: "gone", model: "y" },
      ],
    }),
  });
  try {
    const [first, second] = rowSelects(env.node);
    assert.equal(first.value, "claude-bridge");
    assert.equal(second.value, "gone");
    const missing = optionsOf(second).find((item) => item.getAttribute("value") === "gone");
    assert.equal(missing.textContent, "gone (not found)");
    assert.equal(missing.getAttribute("disabled"), "");
  } finally {
    env.restore();
  }
});

test("saving sends the whole form and shows the saved state", async () => {
  const bodies = [];
  const env = await mount({
    save: async (body) => { bodies.push(body); return { ...settings(), ...body, status: "ok" }; },
  });
  try {
    const node = env.node;
    checkboxOf(node).checked = false;
    perHourOf(node).value = "30";
    rowModels(node)[0].value = "  claude-haiku-4-5  ";
    await submit(node);
    assert.deepEqual(bodies, [{
      enabled: false,
      max_per_hour: 30,
      candidates: [{ connection: "claude-local", model: "claude-haiku-4-5" }],
    }]);
    assert.equal(noteOf(node).textContent, "Saved.");
    assert.equal(checkboxOf(node).checked, false);
  } finally {
    env.restore();
  }
});

test("saving it turned on without a model says that nothing is generated yet", async () => {
  const env = await mount({ save: async (body) => ({ ...settings(), ...body, status: "ok" }) });
  try {
    const node = env.node;
    checkboxOf(node).checked = true;
    while (rowModels(node).length) {
      await node.all("button").find((button) => button.textContent === "Remove").click();
    }
    await submit(node);
    assert.match(noteOf(node).textContent, /no titles are generated yet: add a model/);
  } finally {
    env.restore();
  }
});

test("a 422 detail is shown as text and the form keeps what was typed", async () => {
  const detail = "candidates[0]: connection cannot be used (bridge)";
  const env = await mount({
    save: async () => { throw new Error(detail); },
  });
  try {
    const node = env.node;
    rowModels(node)[0].value = "typed-model";
    await submit(node);
    assert.equal(alertOf(node).textContent, detail);
    assert.equal(rowModels(node)[0].value, "typed-model");
    assert.equal(buttonOf(node, "Save").disabled, false);
  } finally {
    env.restore();
  }
});

test("a per-hour value outside the bounds is refused without a request", async () => {
  let saves = 0;
  const env = await mount({ save: async () => { saves += 1; return settings(); } });
  try {
    const node = env.node;
    for (const value of ["0", "601", "1.5", "abc"]) {
      perHourOf(node).value = value;
      await submit(node);
      assert.equal(alertOf(node).textContent, "Enter a whole number from 1 to 600.");
    }
    assert.equal(saves, 0);
  } finally {
    env.restore();
  }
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

test("a failed load shows the error with Retry, and Retry loads the form", async () => {
  let calls = 0;
  const env = await mount({
    load: async () => {
      calls += 1;
      if (calls === 1) throw new Error("boom");
      return settings();
    },
  });
  try {
    assert.equal(alertOf(env.node).textContent, "Could not load the setting: boom");
    assert.equal(checkboxOf(env.node), undefined);
    await buttonOf(env.node, "Retry").click();
    await flush();
    assert.equal(calls, 2);
    assert.equal(checkboxOf(env.node).checked, true);
  } finally {
    env.restore();
  }
});

const CATALOG = async () => ({ models: [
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

test("a model is picked from the catalog, and the connection follows from it", async () => {
  const bodies = [];
  const env = await mount({
    catalog: CATALOG, load: async () => settings({ candidates: [], connections: CONNECTIONS }),
    save: async (body) => { bodies.push(body); return { ...settings({ connections: CONNECTIONS }), ...body }; },
  });
  try {
    const { node } = env;
    await buttonOf(node, "Add model").click();
    assert.match(pickers(node)[0].textContent, /Choose a model/);
    assert.equal(rowSelects(node)[0].hidden, true, "no connection to choose before a model");
    await submit(node);
    assert.equal(alertOf(node).textContent, "Row 1: choose a model.");
    await pickers(node)[0].click();
    assert.match(openList(node).textContent, /Claude/, "grouped by provider, as in Chat");
    assert.doesNotMatch(openList(node).textContent, /Default/);
    assert.doesNotMatch((await search(node, "fast")).all("button").map((item) => item.textContent).join(), /fast/, "a model that only an unusable connection runs is not offered");
    await pickers(node)[0].click();
    await pick(node, 0, "Haiku 5.5");
    assert.equal(rowModels(node)[0].hidden, true);
    assert.equal(rowSelects(node)[0].hidden, false);
    assert.deepEqual(optionsOf(rowSelects(node)[0]).map((item) => item.textContent), ["claude-local", "claude-spare"]);
    await submit(node);
    assert.deepEqual(bodies[0].candidates, [{ connection: "claude-local", model: "claude-haiku-5-5" }]);
    assert.match(pickers(node)[0].textContent, /Haiku 5\.5/, "still the picked model after saving");
  } finally {
    env.restore();
  }
});

test("changing to a model of another provider moves the connection with it", async () => {
  const env = await mount({
    catalog: CATALOG,
    load: async () => settings({ connections: CONNECTIONS, candidates: [{ connection: "claude-spare", model: "claude-haiku-5-5" }] }),
  });
  try {
    assert.equal(rowSelects(env.node)[0].value, "claude-spare");
    await pick(env.node, 0, "small");
    assert.equal(rowSelects(env.node)[0].value, "nvidia-key");
    assert.equal(rowModels(env.node)[0].value, "small");
  } finally {
    env.restore();
  }
});

test("a saved id the catalog does not list stays as typed text, and Other takes any id", async () => {
  const env = await mount({
    catalog: CATALOG,
    load: async () => settings({ connections: CONNECTIONS, candidates: [{ connection: "claude-local", model: "my-model" }] }),
  });
  try {
    assert.match(pickers(env.node)[0].textContent, /Other/);
    assert.equal(rowModels(env.node)[0].hidden, false);
    assert.equal(rowModels(env.node)[0].value, "my-model");
    await pick(env.node, 0, "Haiku 5.5");
    await pick(env.node, 0, "Other");
    assert.equal(rowModels(env.node)[0].hidden, false);
    assert.equal(rowModels(env.node)[0].value, "");
    assert.equal(optionsOf(rowSelects(env.node)[0]).length, 4, "every connection again");
  } finally {
    env.restore();
  }
});

test("connections missing from the model list are explained once per reason", async () => {
  const { leftOutDetails } = await card();
  const node = leftOutDetails([
    connection("claude-local", true), connection("codex", false, "driver"),
    connection("grok", false, "driver"), connection("child-win", false, "child"),
  ]);
  assert.match(node.textContent, /Why 3 connections are not offered/);
  assert.match(node.textContent, /codex, grok — Codex and tools that connect over ACP/);
  assert.match(node.textContent, /child-win — it runs on a child/);
  assert.equal(leftOutDetails([connection("claude-local", true)]), null);
});
