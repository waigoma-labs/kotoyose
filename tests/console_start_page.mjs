import assert from "node:assert/strict";
import { globSync, readFileSync } from "node:fs";
import { test } from "node:test";
import { api } from "../assets/console/js/core/api.js";
import { flush, installFakeDom } from "./support/fake-dom.mjs";

installFakeDom();
const { renderStart } = await import("../assets/console/js/pages/start/index.js");
const { renderDashboard } = await import("../assets/console/js/pages/dashboard/index.js");
const { guideHash, nextStepsWanted, setGuideGoing, setNextSteps, skipGuide } = await import("../assets/console/js/pages/start/model.js");
const { firstChatIdeas } = await import("../assets/console/js/pages/chat/first-chat.js");
const { el } = await import("../assets/console/js/core/dom.js");

const button = (main, text) => [...main.querySelectorAll("button")].find((node) => node.textContent === text);

test("the guide connects an installed tool, makes the place and saves the folder", async (t) => {
  const { body } = installFakeDom();
  const writes = [];
  let connections = [];
  t.mock.method(api, "setup", async () => ({ home: "/srv/me", tools: { codex: { installed: true }, grok: { installed: false, install: "curl -fsSL 'https://x.example/i.sh' | bash" } } }));
  t.mock.method(api, "connections", async () => ({ connections }));
  t.mock.method(api, "webPushDevices", async () => ({ subscriptions: [] }));
  t.mock.method(api, "startConnectionLogin", async (name, sent) => {
    writes.push(["connection", name, sent.driver]);
    if (writes.length === 1) return { session_id: "s", connection_id: name, status: "failed", error: "Login timed out" };
    connections = [{ id: name, provider: "codex", kind: "subscription", on: "local", state: { auth: "ok" } }];
    return { session_id: "s2", connection_id: name, status: "succeeded" };
  });
  t.mock.method(api, "putPlace", async (name, sent) => { writes.push(["place", name, sent.cwd, sent.roots]); });
  const main = el("main");
  body.append(main);
  const teardown = await renderStart(main, { config: { connections: {}, places: {} } });

  assert.match(main.textContent, /Grok Build xAINot installedInstall/);
  assert.match(main.textContent, /Choose a tool and log in first/);
  assert.match(main.textContent, /Not installed \(1\).*Install command.*x\.example/);
  const current = () => [...main.querySelectorAll("li")].findIndex((node) => node.getAttribute("aria-current") === "step");
  assert.equal(current(), 0);
  await button(main, "Use").fire("click");
  await flush();
  assert.match(main.textContent, /Login timed out/, "a sign-in that failed leaves no connection behind");
  assert.equal(current(), 0);
  writes.length = 0;
  writes.push("again");
  await button(main, "Use").fire("click");
  await flush();
  writes.shift();
  assert.deepEqual(writes, [["connection", "codex-sub", "codex"], ["place", "host", null, []]]);
  assert.match(main.textContent, /Ready/);
  assert.equal(current(), 1);
  assert.doesNotMatch(main.textContent, /Choose a tool and log in first/);

  main.querySelectorAll("input")[0].value = "/srv/me/projects";
  await main.querySelectorAll("form")[0].fire("submit", { preventDefault() {} });
  await flush();
  assert.deepEqual(writes.at(-1), ["place", "host", "/srv/me/projects", ["/srv/me/projects"]]);
  assert.equal(current(), 2);
  teardown();
});

test("a missing tool is installed from the guide, and a failure says why", async (t) => {
  const { body } = installFakeDom();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const tool = { installed: false, install: "curl -fsSL 'https://x.example/i.sh' | bash", installing: false, install_error: null };
  let codex = { ...tool };
  const asked = [];
  t.mock.method(api, "setup", async () => ({ home: "/srv/me", tools: { codex } }));
  t.mock.method(api, "connections", async () => ({ connections: [] }));
  t.mock.method(api, "webPushDevices", async () => ({ subscriptions: [] }));
  t.mock.method(api, "installTool", async (provider) => { asked.push(provider); codex = { ...tool, installing: true }; });
  const main = el("main");
  body.append(main);
  const teardown = await renderStart(main, { config: { connections: {}, places: {} } });
  const poll = async () => { t.mock.timers.tick(2000); await flush(); };

  await button(main, "Install").fire("click");
  await flush();
  assert.deepEqual(asked, ["codex"]);
  assert.match(main.textContent, /Installing…/);
  assert.equal(button(main, "Install"), undefined);

  codex = { ...tool, install_error: "The installer failed.\nno network" };
  await poll();
  assert.match(main.textContent, /Codex was not installed\..*no network/s);
  await button(main, "Install").fire("click");
  await flush();
  codex = { ...tool, installed: true };
  await poll();
  assert.doesNotMatch(main.textContent, /was not installed|Installing/);
  assert.ok(button(main, "Use"));

  const before = api.setup.mock.callCount();
  await poll();
  assert.equal(api.setup.mock.callCount(), before, "it stops looking once nothing is being installed");
  teardown();
});

test("a new chat on a Host without connections opens the guide first", async (t) => {
  installFakeDom();
  const { renderChat } = await import("../assets/console/js/pages/chat/index.js");
  const opened = [];
  const kept = new Map();
  globalThis.location = { hash: "#/chat", replace: (hash) => opened.push(hash) };
  globalThis.localStorage = { getItem: (key) => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value) };
  t.after(() => { delete globalThis.localStorage; });
  await renderChat(el("main"), { config: { connections: {} }, rest: [] });
  assert.deepEqual(opened, ["#/start"]);
  assert.equal(guideHash({ connections: { a: {} } }), null);
  // The last chat of an earlier installation is not a chat of this Host.
  opened.length = 0;
  await renderChat(el("main"), { config: { connections: {}, places: {} }, rest: ["conv-1"] });
  assert.deepEqual(opened, ["#/start"]);
  // Signed in, but not finished: the guide goes on until a folder is chosen or it is skipped.
  setGuideGoing(true);
  assert.equal(guideHash({ connections: { a: {} }, places: { host: { cwd: null } } }), "#/start");
  assert.equal(guideHash({ connections: { a: {} }, places: { host: { cwd: "/srv" } } }), null);
  skipGuide();
  assert.equal(guideHash({ connections: {} }), null);
  assert.equal(guideHash({ connections: { a: {} }, places: {} }), null);
});

test("what comes next is offered to the browser that went through the guide, until dismissed", () => {
  const kept = new Map();
  const storage = { getItem: (key) => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value) };
  assert.equal(nextStepsWanted(storage), false);
  setNextSteps("show", storage);
  assert.equal(nextStepsWanted(storage), true);
  setNextSteps("dismissed", storage);
  setNextSteps("show", storage);
  assert.equal(nextStepsWanted(storage), false);
});

test("an idea for the first chat only fills the message box", async () => {
  const picked = [];
  const node = firstChatIdeas((text) => picked.push(text));
  await node.querySelectorAll("button")[0].fire("click");
  assert.deepEqual(picked, ["Look at this folder and explain what is in it."]);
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

test("no style hides every empty element: an input is one too, like the box for a sign-in code", () => {
  const root = new URL("../assets/console/css/", import.meta.url).pathname;
  const files = globSync("**/*.css", { cwd: root });
  assert.ok(files.length > 10);
  for (const file of files) {
    assert.doesNotMatch(readFileSync(root + file, "utf8"), /(?:^|[\s>+~,])\*?:empty/m, file);
  }
});
