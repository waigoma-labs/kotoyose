// Settings > Secrets and Settings > Connect other apps: what each row says and what its buttons send.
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

const opener = (row) => row.all("button").find((node) => /^(Open|Close): /.test(node.getAttribute("aria-label") ?? ""));

async function mount(t, render, calls, context = {}) {
  const { body } = installFakeDom();
  for (const [name, call] of Object.entries({ tags: async () => ({ tags: {} }), password: async () => ({ available: false }), ...calls })) t.mock.method(api, name, call);
  let refreshed = 0;
  await render(body, { config: {}, refresh: async () => { refreshed += 1; }, ...context });
  await flush();
  return { body, refreshed: () => refreshed };
}

test("a secret in use can be replaced but not deleted; one that is not used can", async (t) => {
  const deleted = [];
  const { body, refreshed } = await mount(t, renderSecrets, {
    secrets: async () => ({ key_id: "k", unmanaged: [], secrets: [
      { name: "openai", set: true, last4: "abcd", used_by: ["connections.openai-api"], purpose: "Team" },
      { name: "old", set: true, last4: "efgh", used_by: [] }] }),
    deleteSecret: async (name) => { deleted.push(name); },
  });
  assert.match(rowOf(body, "openai").textContent, /Used by openai-api/);
  await opener(rowOf(body, "openai")).click();
  assert.match(rowOf(body, "openai").textContent, /NoteTeam/);
  assert.equal(button(rowOf(body, "openai"), "Delete"), undefined);
  assert.equal(rowOf(body, "Secrets to protect"), undefined, "nothing to protect, nothing shown");
  await opener(rowOf(body, "old")).click();
  await button(rowOf(body, "old"), "Delete").click();
  await button(rowOf(body, "old"), "Confirm delete").click();
  assert.deepEqual(deleted, ["old"]);
  assert.equal(refreshed(), 1);
  assert.equal(button(body, "Add a secret").disabled, false);
});

test("secrets kept outside are listed under Secrets to protect, and a Host that cannot encrypt says so", async (t) => {
  const { body } = await mount(t, renderSecrets, { secrets: async () => { throw new Error("secret store disabled"); } },
    { config: { connections: { a: { provider: "openai", secret: "env:OPENAI_API_KEY" } } } });
  assert.match(rowOf(body, "Secrets cannot be saved here").textContent, /secret store disabled/);
  assert.match(rowOf(body, "Secrets to protect").textContent, /Not encrypted.*environment variable OPENAI_API_KEY/);
  assert.equal(button(body, "Add a secret").disabled, true);
  assert.equal(button(body, "Move to Secrets").disabled, true);
});

test("tags say what a secret is, and each change is saved at once without the value", async (t) => {
  const sent = [];
  let fail = false;
  const { body } = await mount(t, renderSecrets, {
    secrets: async () => ({ key_id: "k", unmanaged: [], secrets: [{ name: "gh", set: true, last4: "abcd", used_by: [] }] }),
    tags: async () => ({ tags: { secret: { gh: ["Token"], other: ["Work"] } } }),
    putTags: async (...args) => {
      if (fail) throw new Error("offline");
      sent.push(args);
      return { tags: args[2] };
    },
  });
  await opener(rowOf(body, "gh")).click();
  const row = rowOf(body, "gh");
  assert.match(row.textContent, /# Token/);
  const add = async (text) => {
    await row.all("button").find((node) => node.getAttribute("aria-label")?.startsWith("Add tag")).click();
    const input = row.all("input")[0];
    input.value = text;
    await input.fire("blur");
    await flush();
  };
  await add("Work");
  assert.deepEqual(sent, [["secret", "gh", ["Token", "Work"]]]);
  await row.all("button").find((node) => node.getAttribute("aria-label") === "Remove tag Token").click();
  await flush();
  assert.deepEqual(sent.at(-1), ["secret", "gh", ["Work"]]);
  fail = true;
  await add("API key");
  assert.match(row.textContent, /Could not save the tags: offline/);
  await opener(row).click();
  assert.equal(rowOf(rowOf(body, "Tag Work"), "gh") !== undefined, true, "moved to its new group on closing");
  assert.equal(rowOf(body, "Tag Token"), undefined);
});

test("secrets stand under each of their tags, those without one last; no tags, no headings", async (t) => {
  const secrets = async () => ({ key_id: "k", unmanaged: [], secrets: ["a", "b", "c"].map((name) => ({ name, set: true, used_by: [] })) });
  const layout = (body) => body.all("section").map((node) => node.getAttribute("aria-label"));
  const { body } = await mount(t, renderSecrets, { secrets, tags: async () => ({ tags: { secret: { c: ["Token", "API key"], b: ["Token"] } } }) });
  assert.deepEqual(layout(body), ["Tag API key", "c", "Tag Token", "b", "c", "Tag untagged", "a"]);
  const plain = await mount(t, renderSecrets, { secrets });
  assert.deepEqual(layout(plain.body), ["a", "b", "c"]);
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
  assert.match(notes.textContent, /All models · Chat only/);
  assert.match(notes.textContent, /kys_1…aaaaNot used yetStop/);
  assert.match(notes.textContent, /kys_2…bbbbStopped .*Delete/);
  const editor = rowOf(body, "editor");
  assert.match(editor.textContent, /1 model · Read and edit · 1 folder/);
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
  await button(rowOf(body, "notes"), "Stop").click();
  await button(rowOf(body, "notes"), "Confirm stop").click();
  await button(rowOf(body, "notes"), "Delete").click();
  await button(rowOf(body, "notes"), "Confirm delete").click();
  assert.deepEqual(sent, [["create", "notes-3", "notes"], ["stop", "notes"], ["delete", "notes-2"]]);
});
