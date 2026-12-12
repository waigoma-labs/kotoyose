import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "./support/fake-dom.mjs";
import { api } from "../assets/console/js/core/api.js";
import { mixedSessions, pageOf } from "./support/chat-sessions-fixture.mjs";
import { mountSidebar, _resetForTest } from "../assets/console/js/pages/chat/sidebar.js";
import {
  HISTORY_KIND_KEY, HISTORY_RULES_KEY, loadHistoryRules, loadSendKey,
} from "../assets/console/js/pages/chat/chat-preferences.js";

installFakeDom();
globalThis.location = { hash: "#/chat" };
globalThis.history = { replaceState() {} };
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const withBot = { autoOwners: ["briefing-bot"] };

function memoryStorage(seed = {}) {
  const map = new Map(Object.entries(seed));
  return {
    getItem: (key) => (map.has(key) ? map.get(key) : null),
    setItem: (key, value) => { map.set(key, String(value)); },
  };
}

async function setup(t, { rules = withBot, kind, sessions = mixedSessions() } = {}) {
  _resetForTest();
  globalThis.localStorage = memoryStorage({
    ...(rules && { [HISTORY_RULES_KEY]: JSON.stringify(rules) }),
    ...(kind && { [HISTORY_KIND_KEY]: kind }),
  });
  const calls = [];
  api.projects = async () => ({ projects: [] });
  api.sessions = async (limit, offset, { q } = {}) => {
    calls.push({ limit, offset, q });
    return pageOf(sessions, { limit, offset, q });
  };
  const chat = { isAlive: () => true, main: document.body, catalog: { aliases: [] }, resetToNewChat() {} };
  const sidebar = mountSidebar(chat);
  document.body.append(sidebar.node);
  t.after(() => { sidebar.cleanup(); sidebar.node.remove(); });
  await chat.loadSessions();
  return { chat, sidebar, calls, node: sidebar.node };
}

const rows = (node) => node.all("a").filter((a) => a.className.includes("chat-session-item"));
const named = (node, tag, text) => node.all(tag).find((n) => n.textContent === text);
const kindButton = (node, label) => named(node, "button", label);

test("mine view keeps paging when the first page is all automated", async (t) => {
  const { node, calls } = await setup(t);
  assert.equal(rows(node).length, 0);
  assert.match(node.textContent, /No conversations of this kind in the 50 loaded\./);
  const more = node.all("button").find((b) => b.textContent.startsWith("Load more"));
  assert.ok(more);
  await more.click();
  await flush();
  assert.equal(calls.at(-1).offset, 50);
});

test("kind switch does not refetch", async (t) => {
  const { node, calls } = await setup(t);
  const before = calls.length;
  for (const label of ["Automated", "All", "Mine"]) {
    await kindButton(node, label).click();
    assert.equal(kindButton(node, label).getAttribute("aria-pressed"), "true");
  }
  await kindButton(node, "Automated").click();
  assert.equal(calls.length, before);
  assert.equal(globalThis.localStorage.getItem(HISTORY_KIND_KEY), "auto");
  assert.ok(rows(node).length > 0);
  assert.equal(kindButton(node, "Mine").getAttribute("aria-pressed"), "false");
});

test("stale search response is ignored", async (t) => {
  const { node } = await setup(t, { rules: null });
  const pending = new Map();
  api.sessions = (limit, offset, { q }) => new Promise((resolve) => pending.set(q, () => resolve(
    { items: [{ conversation_key: `chat:${q}`, title: `result ${q}`, owners: ["admin"] }], total: 1 })));
  const input = node.all("input").find((i) => i.getAttribute("aria-label") === "Search chats");
  input.value = "a";
  await input.fire("input");
  await wait(250);
  input.value = "b";
  await input.fire("input");
  await wait(250);
  pending.get("b")();
  await flush();
  pending.get("a")();
  await flush();
  assert.deepEqual(rows(node).map((row) => row.all("span")[0].textContent), ["result b"]);
});

test("range line is shown for a filtered kind and hidden for All once everything is loaded", async (t) => {
  const small = mixedSessions().slice(0, 3);
  const { node } = await setup(t, { sessions: small, kind: "all" });
  const range = node.all("p").find((p) => p.className.includes("chat-history-range"));
  assert.equal(range.getAttribute("role"), "status");
  assert.equal(range.hidden, true);
  await kindButton(node, "Automated").click();
  assert.equal(range.hidden, false);
  assert.equal(range.textContent, "3 shown · 3 of 3 loaded");
});

test("automated rows show the registered label", async (t) => {
  const { node } = await setup(t, { kind: "auto" });
  assert.match(rows(node)[0].textContent, /^夕刊 · \d\d\/\d\d \d\d:\d\d/);
});

test("preferences dialog saves rules", async (t) => {
  const { node, calls } = await setup(t, { rules: null });
  assert.equal(rows(node).length, calls[0].limit);
  await named(node, "button", "Preferences…").click();
  const dialog = document.body.all("dialog")[0];
  assert.ok(dialog);
  const choice = dialog.all("label").find((l) => l.textContent.startsWith("briefing-bot ("));
  assert.ok(choice, "briefing-bot is offered");
  assert.ok(!dialog.all("label").some((l) => l.textContent.startsWith("admin (")));
  choice.all("input")[0].checked = true;
  await dialog.all("form")[0].fire("submit", { preventDefault() {} });
  assert.deepEqual(loadHistoryRules().autoOwners, ["briefing-bot"]);
  assert.equal(document.body.all("dialog").length, 0);
  assert.match(node.textContent, /No conversations of this kind in the \d+ loaded\./);
});

test("preferences dialog offers Send with (Auto by default) and saves the choice for the composer", async (t) => {
  let hinted = 0;
  const { node, chat } = await setup(t, { rules: null });
  chat.syncSendKeyHint = () => { hinted += 1; };
  assert.equal(loadSendKey(), "auto");
  await named(node, "button", "Preferences…").click();
  const dialog = document.body.all("dialog")[0];
  const radios = dialog.all("input").filter((input) => input.getAttribute("type") === "radio");
  assert.deepEqual(radios.map((input) => input.value), ["auto", "enter", "mod-enter"]);
  assert.equal(radios[0].checked, true);
  assert.match(dialog.textContent, /Enter sends unless the on-screen keyboard is open/);
  radios[0].checked = false;
  radios[2].checked = true;
  await dialog.all("form")[0].fire("submit", { preventDefault() {} });
  assert.equal(loadSendKey(), "mod-enter");
  assert.equal(hinted, 1, "the composer is told so its hint updates without a reload");
});

test("an unreadable or unknown stored send key falls back to Auto", () => {
  assert.equal(loadSendKey({ getItem: () => "weird" }), "auto");
  assert.equal(loadSendKey({ getItem: () => { throw new Error("denied"); } }), "auto");
});

test("recentSessions returns the first own conversations", async (t) => {
  const { chat } = await setup(t, { rules: null });
  assert.equal(chat.recentSessions(3).length, 3);
  assert.ok(chat.recentSessions(3).every((item) => item.owners.includes("briefing-bot")));
});

test("recentSessions drops automated-only sessions and keeps mixed ones", async (t) => {
  const all = mixedSessions();
  const { chat } = await setup(t, { sessions: [...all.slice(0, 3), all.find((i) => i.conversation_key === "chat:mixed")] });
  const recent = chat.recentSessions(10);
  assert.ok(recent.length > 0);
  assert.ok(!recent.some((item) => item.owners.length === 1 && item.owners[0] === "briefing-bot"));
  assert.ok(recent.some((item) => item.conversation_key === "chat:mixed"));
});

test("rules hint shows only without saved rules and when other owners are loaded", async (t) => {
  const hint = (node) => node.all("p").find((p) => p.className.includes("chat-history-hint"));
  const open = await setup(t, { rules: null });
  assert.equal(hint(open.node).hidden, false);
  assert.match(hint(open.node).textContent, /^Automated runs in this list\? Choose them in Preferences\.$/);
  await named(hint(open.node), "button", "Preferences").click();
  assert.equal(document.body.all("dialog").length, 1);
  document.body.all("dialog")[0].remove();
  const saved = await setup(t);
  assert.equal(hint(saved.node).hidden, true);
  const mine = mixedSessions().filter((item) => item.owners.every((o) => o === "admin"));
  const own = await setup(t, { rules: null, sessions: mine });
  assert.equal(hint(own.node).hidden, true);
});

test("registered label rows drop the time from the meta line", async (t) => {
  const { node } = await setup(t, { kind: "auto" });
  const meta = rows(node)[0].all("div").find((d) => d.className.includes("chat-session-meta"));
  assert.equal(meta.textContent, "secretary-briefing");
});

test("range line text is not rewritten when unchanged", async (t) => {
  const { chat, node } = await setup(t, { kind: "auto" });
  const range = node.all("p").find((p) => p.className.includes("chat-history-range"));
  let writes = 0;
  let text = range.textContent;
  Object.defineProperty(range, "textContent", {
    get: () => text, set: (value) => { writes += 1; text = value; },
  });
  chat.renderSessionList();
  assert.equal(writes, 0);
});
