// The "Approval judge" card on Settings > Automation, exercised through the fake DOM.

import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "../../../../../tests/support/fake-dom.mjs";
import { api } from "../../core/api.js";

const card = () => import("./approval-judge.js");

const connection = (name, eligible, reason = null) => ({
  name, driver: "claude", data_policy: "no_training", on: "local", eligible, reason,
});

function settings(over = {}) {
  return {
    enabled: true,
    max_per_hour: 120,
    parent_window_seconds: 90,
    candidates: [{ connection: "claude-local", model: "claude-haiku-4-5" }],
    active: true,
    configured: true,
    default: { enabled: true, max_per_hour: 120, candidates: [], parent_window_seconds: 90 },
    bounds: {
      max_candidates: 3,
      max_per_hour: { min: 1, max: 1200 },
      model_max_chars: 200,
      parent_window_seconds: { min: 30, max: 300 },
    },
    connections: [connection("claude-local", true), connection("claude-bridge", false, "bridge")],
    counters: { calls: 7, successes: 5, failures: {}, last_error: null, skipped: {}, cooled: {} },
    ...over,
  };
}

const labelled = (node, tag, label) => node.all(tag).filter((item) => item.getAttribute("aria-label") === label);
const buttonOf = (node, label) => node.all("button").find((item) => item.textContent === label);
const alertOf = (node) => node.all("p").find((item) => item.getAttribute("role") === "alert");
const noteOf = (node) => node.all("p").find((item) => item.getAttribute("role") === "status" && item.textContent);
const checkboxOf = (node) => node.all("input").find((item) => item.getAttribute("type") === "checkbox");
const perHourOf = (node) => labelled(node, "input", "Judge calls per hour")[0];
const windowOf = (node) => labelled(node, "input", "Parent window (seconds)")[0];
const rowModels = (node) => labelled(node, "input", "Model");

async function mount({ load = async () => settings(), save = async (body) => ({ ...settings(), ...body, status: "ok" }) }) {
  const { body } = installFakeDom();
  const original = { load: api.approvalJudgeSettings, save: api.saveApprovalJudgeSettings };
  api.approvalJudgeSettings = load;
  api.saveApprovalJudgeSettings = save;
  const restore = () => Object.assign(api, {
    approvalJudgeSettings: original.load,
    saveApprovalJudgeSettings: original.save,
  });
  const { approvalJudgeCard } = await card();
  const node = approvalJudgeCard();
  body.append(node);
  await flush();
  return { node, restore };
}

async function submit(node) {
  await node.all("form")[0].fire("submit", { preventDefault() {} });
  await flush();
}

test("the card shows the saved settings and the usage counters", async () => {
  const env = await mount({});
  try {
    const node = env.node;
    assert.equal(node.getAttribute("aria-label"), "Approval judge setting");
    assert.equal(checkboxOf(node).checked, true);
    assert.equal(perHourOf(node).value, "120");
    assert.equal(windowOf(node).value, "90");
    assert.equal(rowModels(node)[0].value, "claude-haiku-4-5");
    assert.match(node.textContent, /Calls: 7 · Successes: 5 · Last error: none/);
  } finally {
    env.restore();
  }
});

test("saving sends the whole form, including the parent window", async () => {
  const bodies = [];
  const env = await mount({ save: async (body) => { bodies.push(body); return { ...settings(), ...body }; } });
  try {
    const node = env.node;
    windowOf(node).value = "0";
    perHourOf(node).value = "50";
    await submit(node);
    assert.deepEqual(bodies, [{
      enabled: true,
      max_per_hour: 50,
      parent_window_seconds: 0,
      candidates: [{ connection: "claude-local", model: "claude-haiku-4-5" }],
    }]);
    assert.equal(noteOf(node).textContent, "Saved.");
  } finally {
    env.restore();
  }
});

test("a window of 1 to 29 or above 300, or a per-hour value out of range, is refused without a request", async () => {
  let saves = 0;
  const env = await mount({ save: async () => { saves += 1; return settings(); } });
  try {
    const node = env.node;
    for (const value of ["1", "29", "301", "-1", "abc", ""]) {
      windowOf(node).value = value;
      await submit(node);
      assert.match(alertOf(node).textContent, /^Parent window: enter 0, or a whole number from 30 to 300\.$/);
    }
    windowOf(node).value = "30";
    for (const value of ["0", "1201", "x"]) {
      perHourOf(node).value = value;
      await submit(node);
      assert.match(alertOf(node).textContent, /^Calls per hour: enter a whole number from 1 to 1200\.$/);
    }
    assert.equal(saves, 0);
    windowOf(node).value = "300";
    perHourOf(node).value = "1200";
    await submit(node);
    assert.equal(saves, 1);
  } finally {
    env.restore();
  }
});

test("the server's 422 detail is shown as text", async () => {
  const env = await mount({ save: async () => { throw new Error("candidates[0]: connection cannot be used (bridge)"); } });
  try {
    await submit(env.node);
    assert.equal(alertOf(env.node).textContent, "candidates[0]: connection cannot be used (bridge)");
    assert.equal(buttonOf(env.node, "Save").disabled, false);
  } finally {
    env.restore();
  }
});

test("the PUT goes to the approval-judge path", async () => {
  const prevFetch = globalThis.fetch;
  const calls = [];
  globalThis.fetch = async (path, init = {}) => {
    calls.push({ path, method: init.method });
    return { status: 200, ok: true, text: async () => "{}" };
  };
  try {
    await api.saveApprovalJudgeSettings({ enabled: true });
    assert.deepEqual(calls, [{ path: "/admin/settings/approval-judge", method: "PUT" }]);
  } finally {
    globalThis.fetch = prevFetch;
  }
});

test("the card says what really happens: the model may allow or deny, then the parent, then you", async () => {
  const env = await mount({});
  try {
    const text = env.node.textContent;
    assert.match(text, /Let a model approve or deny delegated agents' tool calls before asking me/);
    assert.match(text, /the selected model may allow or deny the call itself\. If it is unsure, the parent agent is asked\. Whatever neither settles still comes to you\./);
    assert.doesNotMatch(text, /cheaper/);
  } finally {
    env.restore();
  }
});
