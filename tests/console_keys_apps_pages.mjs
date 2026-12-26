// Settings > Keys and Settings > Connect other apps: what each row says and what its buttons send.
import assert from "node:assert/strict";
import { test } from "node:test";
import { flush, installFakeDom } from "./support/fake-dom.mjs";

installFakeDom();
globalThis.requestAnimationFrame = (callback) => callback();
globalThis.location = { hash: "", origin: "http://home:8000" };
const { api } = await import("../assets/console/js/core/api.js");
const { renderSecrets } = await import("../assets/console/js/pages/secrets/index.js");
const { renderEndpoint } = await import("../assets/console/js/pages/endpoint/index.js");
const { FakeElement } = await import("./support/fake-dom.mjs");
FakeElement.prototype.showModal ??= () => {};
FakeElement.prototype.select ??= () => {};

const rowOf = (root, title) => root.all("section").find((node) => node.getAttribute("aria-label") === title);
const button = (root, label) => root.all("button").find((node) => node.textContent === label);

async function mount(t, render, calls, context = {}) {
  const { body } = installFakeDom();
  for (const [name, call] of Object.entries(calls)) t.mock.method(api, name, call);
  let refreshed = 0;
  await render(body, { config: {}, refresh: async () => { refreshed += 1; }, ...context });
  await flush();
  return { body, refreshed: () => refreshed };
}

test("a key in use can be replaced but not deleted; one that is not used can", async (t) => {
  const deleted = [];
  const { body, refreshed } = await mount(t, renderSecrets, {
    secrets: async () => ({ key_id: "k", unmanaged: [], secrets: [
      { name: "openai", set: true, last4: "abcd", used_by: ["connections.openai-api"], purpose: "Team" },
      { name: "old", set: true, last4: "efgh", used_by: [] }] }),
    deleteSecret: async (name) => { deleted.push(name); },
  });
  assert.match(rowOf(body, "openai").textContent, /Used by openai-api · Team/);
  assert.equal(button(rowOf(body, "openai"), "Delete"), undefined);
  assert.equal(rowOf(body, "Keys to protect"), undefined, "nothing to protect, nothing shown");
  await button(rowOf(body, "old"), "Delete").click();
  await button(rowOf(body, "old"), "Confirm delete").click();
  assert.deepEqual(deleted, ["old"]);
  assert.equal(refreshed(), 1);
  assert.equal(button(body, "Add a key").disabled, false);
});

test("keys kept outside are listed under Keys to protect, and a Host that cannot encrypt says so", async (t) => {
  const { body } = await mount(t, renderSecrets, { secrets: async () => { throw new Error("secret store disabled"); } },
    { config: { connections: { a: { provider: "openai", secret: "env:OPENAI_API_KEY" } } } });
  assert.match(rowOf(body, "Keys cannot be saved here").textContent, /secret store disabled/);
  assert.match(rowOf(body, "Keys to protect").textContent, /environment variable OPENAI_API_KEY · Not encrypted/);
  assert.equal(button(body, "Add a key").disabled, true);
  assert.equal(button(body, "Move to saved keys").disabled, true);
});

const apps = {
  children: async () => ({ children: [] }),
  clients: async () => ({ clients: [
    { name: "notes", aliases: ["*"], places: ["isolated"], max_surface: "read", workspace_roots: [] },
    { name: "editor", aliases: ["a"], places: ["child:win"], max_surface: "write", workspace_roots: ["/w"] }] }),
  apiKeys: async () => ({ keys: [
    { name: "notes", client: "notes", prefix: "kys_1", last4: "aaaa" },
    { name: "notes-2", client: "notes", prefix: "kys_2", last4: "bbbb", revoked_at: "2026-12-01T00:00:00Z" },
    { name: "lost", client: null, prefix: "kys_3", last4: "cccc" }] }),
};

test("each app shows what it can use with its own keys, and keys without an app stand apart", async (t) => {
  const { body } = await mount(t, renderEndpoint, apps);
  assert.match(rowOf(body, "Address for other apps").textContent, /http:\/\/home:8000\/v1/);
  const notes = rowOf(body, "notes");
  assert.match(notes.textContent, /All models · Chat only, no folders/);
  assert.match(notes.textContent, /kys_1…aaaaNot used yetStop this key/);
  assert.match(notes.textContent, /kys_2…bbbbStopped .*Delete/);
  const editor = rowOf(body, "editor");
  assert.match(editor.textContent, /1 model · Can read and edit files in 1 folder/);
  assert.match(editor.textContent, /Not connected: child:win.*No key yet/);
  assert.match(rowOf(body, "Keys without an app").textContent, /kys_3…cccc/);
});

test("a new key takes a free name, a working key is stopped, and a stopped one deleted", async (t) => {
  const sent = [];
  const { body } = await mount(t, renderEndpoint, {
    ...apps,
    createApiKey: async (...args) => { sent.push(["create", ...args]); return { name: args[0], client: args[1], key: "kys_new" }; },
    revokeApiKey: async (name) => { sent.push(["stop", name]); },
    deleteApiKey: async (name) => { sent.push(["delete", name]); },
  });
  await button(rowOf(body, "notes"), "New key").click();
  assert.match(body.all("dialog")[0].textContent, /It is not shown again/);
  await button(rowOf(body, "notes"), "Stop this key").click();
  await button(rowOf(body, "notes"), "Confirm stop").click();
  await button(rowOf(body, "notes"), "Delete").click();
  await button(rowOf(body, "notes"), "Confirm delete").click();
  assert.deepEqual(sent, [["create", "notes-3", "notes"], ["stop", "notes"], ["delete", "notes-2"]]);
});
