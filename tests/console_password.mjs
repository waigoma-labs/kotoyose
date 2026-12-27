// The password of the Console on a Windows Host: where it is offered, and what saving it does.
import assert from "node:assert/strict";
import { test } from "node:test";
import { flush, installFakeDom } from "./support/fake-dom.mjs";

installFakeDom();
const { api } = await import("../assets/console/js/core/api.js");
const { passwordRow } = await import("../assets/console/js/pages/settings/password.js");
const { renderSecrets } = await import("../assets/console/js/pages/secrets/index.js");

const FRESH = { available: true, set: false, waiting: false, user: "admin", min_length: 8 };
const offline = async () => { throw new Error("Set a password first"); };

async function mount(t, view, calls = {}, render = (body) => body.append(passwordRow())) {
  const { body } = installFakeDom();
  let reloads = 0;
  // The Host that answers changes once it was asked to restart.
  const host = { instance: "a" };
  t.mock.method(globalThis, "fetch", async () => ({ ok: true, json: async () => ({ ...host }) }));
  globalThis.location = { hash: "#/settings/general", reload: () => { reloads += 1; } };
  for (const [name, call] of Object.entries({ password: async () => view, ...calls })) t.mock.method(api, name, call);
  await render(body);
  await flush();
  const inputs = () => body.all("input").filter((node) => node.getAttribute("type") === "password");
  const submit = () => body.all("form")[0].fire("submit", { preventDefault() {} });
  return { body, host, reloads: () => reloads, inputs, submit, alert: () => body.all("p").filter((node) => node.getAttribute("role") === "alert").map((node) => node.textContent).join("") };
}

test("a first password is saved, then the Host restarts and the page loads again", async (t) => {
  const sent = [];
  const { host, reloads, inputs, submit, alert } = await mount(t, FRESH, {
    savePassword: async (body) => { sent.push(body); return { ...FRESH, waiting: true }; },
    hostRestart: async (interrupt) => { sent.push(interrupt); host.instance = "b"; },
  });
  const [next, again] = inputs();
  next.value = "long-enough";
  again.value = "something else";
  await submit();
  assert.match(alert(), /not the same/);
  assert.deepEqual(sent, []);
  again.value = "long-enough";
  await submit();
  await flush();
  assert.deepEqual(sent, [{ password: "long-enough" }, false], "running chats are not stopped");
  assert.deepEqual([reloads(), location.hash], [1, "#/settings/general"]);
});

test("changing it asks for the current one, and a restart that cannot start leaves a way to it", async (t) => {
  const sent = [];
  const { body, reloads, inputs, submit } = await mount(t, { ...FRESH, set: true }, {
    savePassword: async (change) => { sent.push(change); return { ...FRESH, set: true, waiting: true }; },
    hostRestart: async () => { throw new Error("busy"); },
  });
  for (const [index, value] of ["old-password", "new-password", "new-password"].entries()) inputs()[index].value = value;
  await submit();
  await flush();
  assert.deepEqual(sent, [{ password: "new-password", current: "old-password" }]);
  assert.match(body.textContent, /Used after a restart/);
  assert.match(body.textContent, /Restart on the Updates page/);
  assert.equal(reloads(), 0);
});

test("it is not shown where this Host cannot change it", async (t) => {
  const { body } = await mount(t, { available: false, set: true });
  assert.equal(body.all("section")[0].hidden, true);
});

test("Secrets asks for a password first, and only then", async (t) => {
  const page = (body) => renderSecrets(body, { config: {} });
  const calls = { secrets: offline, tags: async () => ({ tags: {} }) };
  const first = await mount(t, FRESH, calls, page);
  assert.match(first.body.textContent, /Set a password to save secrets/);
  assert.equal(first.inputs().length, 2);
  const set = await mount(t, { ...FRESH, set: true }, calls, page);
  assert.match(set.body.textContent, /Secrets cannot be saved here/);
});
