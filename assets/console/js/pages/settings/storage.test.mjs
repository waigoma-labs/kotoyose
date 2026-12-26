// Where data is stored: the rows on Settings > General and Advanced, exercised through the fake DOM.

import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "../../../../../tests/support/fake-dom.mjs";
import { api } from "../../core/api.js";

const buttonOf = (node, label) => node.all("button").find((item) => item.textContent === label);
const opener = (row) => row.all("button").find((node) => /^(Open|Close): /.test(node.getAttribute("aria-label") ?? ""));
const sqlite = { managed: true, supervised: true, current: { kind: "sqlite", path: "/srv/kotoyose.db" }, size_bytes: 2048, env_postgres: null, pending: null, error: null };
const planned = { ...sqlite, pending: { to: { kind: "postgres", address: "192.0.2.7:5432/chats" }, copy: true } };

async function mount(t, view, calls = {}, name = "databaseRow") {
  const { body } = installFakeDom();
  const original = { ...api };
  t.after(() => Object.assign(api, original));
  Object.assign(api, { storageSettings: async () => view }, calls);
  const node = (await import("./storage.js"))[name]();
  body.append(node);
  await flush();
  return node;
}
const submit = async (node) => { await node.all("form")[0].fire("submit", { preventDefault() {} }); await flush(); };

test("moving to PostgreSQL is planned with a copy, and the plan can be cancelled", async (t) => {
  const plans = [];
  const node = await mount(t, sqlite, {
    planStorage: async (body) => { plans.push(body); return body.kind ? planned : sqlite; },
  });
  assert.match(node.textContent, /File \(SQLite\)/);
  await opener(node).click();
  node.all("input").find((item) => item.getAttribute("type") !== "checkbox").value = "postgres://192.0.2.7/chats";
  await submit(node);
  assert.deepEqual(plans, [{ kind: "postgres", url: "postgres://192.0.2.7/chats", copy: true }]);
  assert.match(node.textContent, /PostgreSQL at the next start/);
  await opener(node).click();
  assert.match(node.textContent, /PostgreSQL is used from the next start, with a copy of the current data/);
  await buttonOf(node, "Cancel").click();
  await flush();
  assert.deepEqual(plans[1], { kind: null });
  assert.equal(opener(node).getAttribute("aria-expanded"), "false");
});

test("a refused address keeps the form and shows the reason", async (t) => {
  const node = await mount(t, sqlite, { planStorage: async () => { throw new Error("PostgreSQL did not answer in time."); } });
  await opener(node).click();
  await submit(node);
  assert.match(node.textContent, /did not answer in time/);
  assert.equal(buttonOf(node, "Use from the next start").disabled, false);
  assert.equal(opener(node).getAttribute("aria-expanded"), "true", "still open");
});

test("a failed move is explained, and a memory-only Host warns that nothing is kept", async (t) => {
  const failed = await mount(t, { ...sqlite, error: "the new database already has data" });
  assert.match(failed.textContent, /nothing changed: the new database already has data/);
  const memory = { managed: false, supervised: false, current: { kind: "memory" } };
  const row = await mount(t, memory);
  assert.match(row.textContent, /everything is lost when Kotoyose stops/);
  assert.equal(opener(row), undefined);
  assert.match((await mount(t, memory, {}, "storageRow")).textContent, /Not saved$/);
});

test("General shows where the file is and backs it up; a PostgreSQL database has no backup button", async (t) => {
  const node = await mount(t, sqlite, { backUpStorage: async () => ({ path: "/srv/backups/k.db" }) }, "storageRow");
  assert.match(node.textContent, /File on this computer · 2 KiB.*\/srv\/kotoyose\.db.*Use PostgreSQL instead/);
  await buttonOf(node, "Back up now").click();
  assert.match(node.textContent, /Saved to \/srv\/backups\/k\.db/);
  const postgres = await mount(t, { ...sqlite, current: { kind: "postgres", address: "192.0.2.7:5432/chats" }, size_bytes: null }, {}, "storageRow");
  assert.match(postgres.textContent, /PostgreSQL database.*192\.0\.2\.7:5432\/chats/);
  assert.equal(buttonOf(postgres, "Back up now"), undefined);
});
