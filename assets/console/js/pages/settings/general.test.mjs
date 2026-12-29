// The switches of Settings > General, exercised through the fake DOM.

import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "../../../../../tests/support/fake-dom.mjs";
import { api } from "../../core/api.js";

installFakeDom();
const { renderGeneral } = await import("./general.js");
const TITLES = { restart: "Continue chats after a restart", limit: "Continue chats when a limit resets", machines: "Set up new machines automatically" };

async function mount(t, over = {}) {
  const { body } = installFakeDom();
  const calls = {
    storageSettings: async () => ({ managed: true, current: { kind: "sqlite", path: "/srv/k.db" }, size_bytes: 1 }),
    password: async () => ({ available: false, set: true }),
    resumeSettings: async () => ({ value: true }), limitResumeSettings: async () => ({ value: false }),
    childAutoSettings: async () => ({ enabled: true }), ...over,
  };
  for (const [name, call] of Object.entries(calls)) t.mock.method(api, name, call);
  renderGeneral(body);
  await flush();
  const row = (title) => body.all("section").find((item) => item.getAttribute("aria-label") === title);
  return {
    row,
    control: (title) => row(title).all("button").find((item) => item.getAttribute("role") === "switch"),
    alert: (title) => row(title).all("p").find((item) => item.getAttribute("role") === "alert").textContent,
  };
}

test("each switch shows the saved value, and saves its own setting at once", async (t) => {
  const saved = [];
  const { control } = await mount(t, {
    saveResumeSettings: async (body) => { saved.push(["restart", body]); return body; },
    saveLimitResumeSettings: async (body) => { saved.push(["limit", body]); return body; },
    saveChildAutoSettings: async (body) => { saved.push(["machines", body]); return body; },
  });
  assert.deepEqual(Object.values(TITLES).map((title) => control(title).getAttribute("aria-checked")), ["true", "false", "true"]);
  for (const title of Object.values(TITLES)) await control(title).click();
  await flush();
  assert.deepEqual(saved, [["restart", { value: false }], ["limit", { value: true }], ["machines", { enabled: false }]]);
  assert.deepEqual(Object.values(TITLES).map((title) => control(title).getAttribute("aria-checked")), ["false", "true", "false"]);
});

test("what only some need to know is behind the (i) of its row", async (t) => {
  const { row } = await mount(t);
  const limit = row(TITLES.limit);
  const text = limit.all("div").find((item) => item.className === "setting-row-info");
  const about = limit.all("button").find((item) => item.getAttribute("aria-label")?.startsWith("About: "));
  assert.equal(text.hidden, true);
  await about.click();
  assert.equal(text.hidden, false);
  assert.equal(about.getAttribute("aria-expanded"), "true");
  assert.match(text.textContent, /over 3 hours/);
});

test("the switch is disabled while the save is pending, and a failure leaves it where it was", async (t) => {
  let fail;
  const { control, alert } = await mount(t, { saveChildAutoSettings: () => new Promise((_, reject) => { fail = reject; }) });
  void control(TITLES.machines).click();
  assert.equal(control(TITLES.machines).disabled, true);
  fail(new Error("enabled must be a boolean or null"));
  await flush();
  assert.equal(control(TITLES.machines).disabled, false);
  assert.equal(control(TITLES.machines).getAttribute("aria-checked"), "true");
  assert.equal(alert(TITLES.machines), "enabled must be a boolean or null");
});

test("a setting that cannot be loaded leaves the others working, and Retry loads it", async (t) => {
  let calls = 0;
  const { row, control, alert } = await mount(t, {
    resumeSettings: async () => { calls += 1; if (calls === 1) throw new Error("boom"); return { value: false }; },
  });
  assert.equal(alert(TITLES.restart), "Could not load the setting: boom");
  assert.ok(control(TITLES.limit));
  await row(TITLES.restart).all("button").find((item) => item.textContent === "Retry").click();
  await flush();
  assert.equal(control(TITLES.restart).getAttribute("aria-checked"), "false");
});
