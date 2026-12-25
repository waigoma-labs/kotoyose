// The "Storage" card on Settings > General, exercised through the fake DOM.

import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "../../../../../tests/support/fake-dom.mjs";
import { api } from "../../core/api.js";

const buttonOf = (node, label) => node.all("button").find((item) => item.textContent === label);
const sqlite = { managed: true, supervised: true, current: { kind: "sqlite", path: "/srv/kotoyose.db" }, size_bytes: 2048, env_postgres: null, pending: null, error: null };
const planned = { ...sqlite, pending: { to: { kind: "postgres", address: "192.0.2.7:5432/chats" }, copy: true } };

async function mount(t, view, calls = {}) {
  const { body } = installFakeDom();
  const original = { ...api };
  t.after(() => Object.assign(api, original));
  Object.assign(api, { storageSettings: async () => view }, calls);
  const { storageCard } = await import("./storage.js");
  const node = storageCard();
  body.append(node);
  await flush();
  return node;
}

test("choosing PostgreSQL plans a switch with a copy, and the plan can be cancelled", async (t) => {
  const plans = [];
  const node = await mount(t, sqlite, {
    planStorage: async (body) => { plans.push(body); return body.kind ? planned : sqlite; },
  });
  const save = buttonOf(node, "Use from the next start");
  assert.equal(save.hidden, true, "nothing to save while the current storage is chosen");
  await buttonOf(node, "PostgreSQL").fire("click");
  assert.equal(save.hidden, false);
  node.all("input").find((item) => item.getAttribute("type") !== "checkbox").value = "postgres://192.0.2.7/chats";
  await save.fire("click");
  await flush();
  assert.deepEqual(plans, [{ kind: "postgres", url: "postgres://192.0.2.7/chats", copy: true }]);
  assert.match(node.textContent, /PostgreSQL is used from the next start, with a copy of the current data/);
  await buttonOf(node, "Cancel").fire("click");
  await flush();
  assert.deepEqual(plans[1], { kind: null });
  assert.ok(buttonOf(node, "Use from the next start"));
});

test("a refused address keeps the form and shows the reason", async (t) => {
  const node = await mount(t, sqlite, {
    planStorage: async () => { throw new Error("PostgreSQL did not answer in time."); },
  });
  await buttonOf(node, "PostgreSQL").fire("click");
  await buttonOf(node, "Use from the next start").fire("click");
  await flush();
  assert.match(node.textContent, /did not answer in time/);
  assert.equal(buttonOf(node, "Use from the next start").disabled, false);
});

test("a failed switch is explained, and a memory-only Host warns that nothing is kept", async (t) => {
  const failed = await mount(t, { ...sqlite, error: "the new database already has data" });
  assert.match(failed.textContent, /nothing changed: the new database already has data/);
  const memory = await mount(t, { managed: false, supervised: false, current: { kind: "memory" } });
  assert.match(memory.textContent, /lost when this Host stops/);
  assert.equal(buttonOf(memory, "Use from the next start"), undefined);
});
