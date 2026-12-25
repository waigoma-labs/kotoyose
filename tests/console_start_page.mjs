import assert from "node:assert/strict";
import { test } from "node:test";
import { api } from "../assets/console/js/core/api.js";
import { flush, installFakeDom } from "./support/fake-dom.mjs";

installFakeDom();
const { renderStart } = await import("../assets/console/js/pages/start/index.js");
const { renderDashboard } = await import("../assets/console/js/pages/dashboard/index.js");
const { el } = await import("../assets/console/js/core/dom.js");

const button = (main, text) => [...main.querySelectorAll("button")].find((node) => node.textContent === text);

test("the guide connects an installed tool, makes the place and saves the folder", async (t) => {
  const { body } = installFakeDom();
  const writes = [];
  let connections = [];
  t.mock.method(api, "setup", async () => ({ home: "/srv/me", tools: { codex: { installed: true }, grok: { installed: false } } }));
  t.mock.method(api, "connections", async () => ({ connections }));
  t.mock.method(api, "webPushDevices", async () => ({ subscriptions: [] }));
  t.mock.method(api, "putConnection", async (name, sent) => {
    writes.push(["connection", name, sent.driver]);
    connections = [{ id: name, provider: "codex", kind: "subscription", on: "local", state: { auth: "ok" } }];
  });
  t.mock.method(api, "putPlace", async (name, sent) => { writes.push(["place", name, sent.cwd, sent.roots]); });
  const main = el("main");
  body.append(main);
  const teardown = await renderStart(main, { config: { connections: {}, places: {} } });

  assert.match(main.textContent, /Grok Build xAINot installed/);
  assert.match(main.textContent, /Choose a tool and log in first/);
  await button(main, "Use").fire("click");
  await flush();
  assert.deepEqual(writes, [["connection", "codex-sub", "codex"], ["place", "host", null, []]]);
  assert.match(main.textContent, /Ready/);
  assert.doesNotMatch(main.textContent, /Choose a tool and log in first/);

  main.querySelectorAll("input")[0].value = "/srv/me/projects";
  await main.querySelectorAll("form")[0].fire("submit", { preventDefault() {} });
  await flush();
  assert.deepEqual(writes.at(-1), ["place", "host", "/srv/me/projects", ["/srv/me/projects"]]);
  teardown();
});

test("the Dashboard of a Host without connections opens the guide until it is skipped", async (t) => {
  const { body } = installFakeDom();
  const main = el("main");
  body.append(main);
  const opened = [];
  globalThis.location = { hash: "#/dashboard", replace: (hash) => opened.push(hash) };
  const kept = new Map();
  globalThis.localStorage = { getItem: (key) => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value) };
  t.after(() => { delete globalThis.localStorage; });
  await renderDashboard(main, { config: { connections: {} }, counts: {} });
  assert.deepEqual(opened, ["#/start"]);
  assert.equal(main.children.length, 0);
});
