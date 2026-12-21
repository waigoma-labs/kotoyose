// The "Child connections" switch on Settings > General, exercised through the fake DOM.

import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "../../../../../tests/support/fake-dom.mjs";
import { api } from "../../core/api.js";

const card = () => import("./child-auto.js");

const checkboxOf = (node) => node.all("input").find((item) => item.getAttribute("type") === "checkbox");
const buttonOf = (node, label) => node.all("button").find((item) => item.textContent === label);
const alertOf = (node) => node.all("p").find((item) => item.getAttribute("role") === "alert");
const noteOf = (node) => node.all("p").find((item) => item.getAttribute("role") === "status" && item.textContent);

/** Mounts the card with the given API stand-ins. Call `restore()` in a `finally`. */
async function mount({ load, save = async () => ({ enabled: true }) }) {
  const { body } = installFakeDom();
  const original = { load: api.childAutoSettings, save: api.saveChildAutoSettings };
  api.childAutoSettings = load;
  api.saveChildAutoSettings = save;
  const restore = () => Object.assign(api, { childAutoSettings: original.load, saveChildAutoSettings: original.save });
  const { childAutoCard } = await card();
  const node = childAutoCard();
  body.append(node);
  await flush();
  return { node, restore };
}

test("the switch shows the saved value", async () => {
  const off = await mount({ load: async () => ({ enabled: false, configured: true, default: true }) });
  try {
    assert.equal(checkboxOf(off.node).checked, false);
  } finally {
    off.restore();
  }
  const on = await mount({ load: async () => ({ enabled: true, configured: false, default: true }) });
  try {
    assert.equal(checkboxOf(on.node).checked, true);
    assert.equal(buttonOf(on.node, "Use default"), undefined, "the switch is the only control");
  } finally {
    on.restore();
  }
});

test("changing the switch saves at once and says what happened", async () => {
  const saves = [];
  const env = await mount({
    load: async () => ({ enabled: true, configured: false, default: true }),
    save: async (body) => { saves.push(body); return { enabled: body.enabled }; },
  });
  try {
    const input = checkboxOf(env.node);
    input.checked = false;
    await input.fire("change");
    await flush();
    assert.deepEqual(saves, [{ enabled: false }]);
    assert.equal(input.checked, false);
    assert.match(noteOf(env.node).textContent, /Off\. Nothing is created/);
  } finally {
    env.restore();
  }
});

test("the switch is disabled while the save is pending", async () => {
  let release;
  const env = await mount({
    load: async () => ({ enabled: true, configured: false, default: true }),
    save: () => new Promise((resolve) => { release = resolve; }),
  });
  try {
    const input = checkboxOf(env.node);
    input.checked = false;
    const pending = input.fire("change");
    await flush();
    assert.equal(input.disabled, true);
    release({ enabled: false });
    await pending;
    await flush();
    assert.equal(input.disabled, false);
    assert.equal(input.checked, false);
  } finally {
    env.restore();
  }
});

test("a failed save shows the server message and puts the switch back", async () => {
  const env = await mount({
    load: async () => ({ enabled: true, configured: false, default: true }),
    save: async () => { throw new Error("enabled must be a boolean or null"); },
  });
  try {
    const input = checkboxOf(env.node);
    input.checked = false;
    await input.fire("change");
    await flush();
    assert.equal(input.checked, true);
    assert.equal(input.disabled, false);
    assert.equal(alertOf(env.node).textContent, "enabled must be a boolean or null");
  } finally {
    env.restore();
  }
});

test("a failed load shows the error with Retry, and Retry loads the switch", async () => {
  let calls = 0;
  const env = await mount({
    load: async () => {
      calls += 1;
      if (calls === 1) throw new Error("boom");
      return { enabled: false, configured: true, default: true };
    },
  });
  try {
    assert.equal(alertOf(env.node).textContent, "Could not load the setting: boom");
    assert.equal(checkboxOf(env.node), undefined);
    await buttonOf(env.node, "Retry").click();
    await flush();
    assert.equal(calls, 2);
    assert.equal(checkboxOf(env.node).checked, false);
  } finally {
    env.restore();
  }
});
