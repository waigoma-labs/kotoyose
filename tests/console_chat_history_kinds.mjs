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

async function setup(t, { rules = withBot, kind, sessions = mixedSessions(), hold } = {}) {
  _resetForTest();
  globalThis.localStorage = memoryStorage({
    ...(rules && { [HISTORY_RULES_KEY]: JSON.stringify(rules) }),
    ...(kind && { [HISTORY_KIND_KEY]: kind }),
  });
  const calls = [];
  api.projects = async () => ({ projects: [] });
  api.sessions = async (limit, offset, { q } = {}) => {
    calls.push({ limit, offset, q });
    if (hold) await hold(offset);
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
  await flush();
  assert.equal(rows(node).length, 4, "the console-owned conversations show after the auto-loads");
  const more = node.all("button").find((b) => b.textContent.startsWith("Load more"));
  assert.ok(more);
  await more.click();
  await flush();
  assert.equal(calls.at(-1).offset, 300);
});

test("Mine pages on by itself while fewer than 10 rows show, and stops at 5 extra pages", async (t) => {
  const { node, calls } = await setup(t);
  await flush();
  assert.deepEqual(calls.map((call) => call.offset), [0, 50, 100, 150, 200, 250]);
  const range = node.all("p").find((p) => p.className.includes("chat-history-range"));
  assert.equal(range.textContent, "4 shown · 300 of 710 loaded");
});

test("auto-load stops once 10 rows of the kind are visible", async (t) => {
  const { node, calls } = await setup(t, { kind: "auto" });
  await flush();
  assert.equal(calls.length, 1);
  assert.ok(rows(node).length >= 10);
});

test("the range line reads Loading more while an auto-load runs", async (t) => {
  let release;
  const { node } = await setup(t, { hold: (offset) => (offset === 50 ? new Promise((r) => { release = r; }) : null) });
  const range = node.all("p").find((p) => p.className.includes("chat-history-range"));
  assert.equal(range.textContent, "Loading more…");
  release();
  await flush();
  assert.match(range.textContent, /^4 shown · /);
});

test("a kind switch during an auto-load cancels it", async (t) => {
  let release;
  const { node, calls } = await setup(t, { hold: (offset) => (offset === 50 ? new Promise((r) => { release = r; }) : null) });
  assert.deepEqual(calls.map((call) => call.offset), [0, 50]);
  await kindButton(node, "Automated").click();
  release();
  await flush();
  assert.deepEqual(calls.map((call) => call.offset), [0, 50], "no further page is requested");
  const range = node.all("p").find((p) => p.className.includes("chat-history-range"));
  assert.equal(range.textContent, "50 shown · 50 of 710 loaded", "the late page was dropped");
});

test("a new search cancels an auto-load and starts from the first page", async (t) => {
  let release;
  const { node, calls } = await setup(t, { hold: (offset) => (offset === 50 ? new Promise((r) => { release = r; }) : null) });
  const input = node.all("input").find((i) => i.getAttribute("aria-label") === "Search chats");
  input.value = "旅行";
  await input.fire("input");
  await wait(250);
  release();
  await flush();
  assert.equal(calls.at(-1).q, "旅行");
  assert.ok(calls.slice(2).every((call) => call.q === "旅行"));
  assert.equal(rows(node).length, 1);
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
  await flush();
  assert.deepEqual(loadHistoryRules().autoOwners, ["briefing-bot"]);
  assert.equal(document.body.all("dialog").length, 0);
  assert.match(node.textContent, /4 shown · 300 of 710 loaded/);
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

test("the rules hint treats empty saved rules as no rules", async (t) => {
  const hint = (node) => node.all("p").find((p) => p.className.includes("chat-history-hint"));
  const empty = await setup(t, { rules: { autoOwners: [], autoAliases: [], labelFields: ["edition_label"] } });
  assert.equal(hint(empty.node).hidden, false, "saving only the send key stores empty rules and keeps the hint");
  const onlyAliases = await setup(t, { rules: { autoOwners: [], autoAliases: ["secretary-briefing"] } });
  assert.equal(hint(onlyAliases.node).hidden, true);
  const onlyOwners = await setup(t, { rules: withBot });
  assert.equal(hint(onlyOwners.node).hidden, true);
});

test("Automated models counts only conversations with no owner and says so", async (t) => {
  const all = mixedSessions();
  const sessions = [...all.filter((item) => item.owners.includes("briefing-bot")).slice(0, 3),
    ...all.filter((item) => item.owners.length === 0)];
  const { node } = await setup(t, { rules: { autoAliases: ["ghost-model"] }, kind: "all", sessions });
  await named(node, "button", "Preferences…").click();
  const dialog = document.body.all("dialog")[0];
  const labels = dialog.all("label").map((l) => l.textContent);
  assert.ok(!labels.some((text) => text.startsWith("secretary-briefing")), "owned (bot) conversations are not counted");
  assert.ok(labels.includes("local-claude (3)"), "only the three ownerless conversations are counted");
  assert.ok(labels.includes("ghost-model (0)"), "a saved rule that is not seen stays listed");
  assert.match(dialog.textContent, /Applies to conversations with no owner\./);
  dialog.remove();
});

test("recents ignore a search typed in the sidebar", async (t) => {
  const { chat, node } = await setup(t, { rules: null });
  const before = chat.recentSessions(3).map((item) => item.conversation_key);
  assert.equal(before.length, 3);
  const input = node.all("input").find((i) => i.getAttribute("aria-label") === "Search chats");
  input.value = "旅行";
  await input.fire("input");
  await wait(250);
  await flush();
  assert.equal(rows(node).length, 1, "the list is narrowed");
  assert.deepEqual(chat.recentSessions(3).map((item) => item.conversation_key), before);
});

test("a plain reload after the auto-load cap requests no extra pages and shows no Loading more", async (t) => {
  const { chat, node, calls } = await setup(t);
  await flush();
  assert.equal(calls.length, 6);
  await chat.loadSessions();
  await flush();
  assert.ok(calls.slice(6).every((call) => call.offset < 300), "only the reload itself, no appended pages");
  const range = node.all("p").find((p) => p.className.includes("chat-history-range"));
  assert.equal(range.textContent, "4 shown · 300 of 710 loaded");
});

test("a reload with more than 200 rows loaded asks in chunks of at most 200 and keeps every row", async (t) => {
  const { chat, node, calls } = await setup(t, { kind: "all" });
  for (let i = 0; i < 5; i += 1) await chat.loadSessions({ append: true });
  const before = calls.length;
  await chat.loadSessions();
  await flush();
  const reload = calls.slice(before);
  assert.ok(reload.length >= 2 && reload.every((call) => call.limit <= 200));
  assert.deepEqual(reload.map((call) => call.offset), [0, 200]);
  assert.equal(reload.reduce((sum, call) => sum + call.limit, 0), 300);
  assert.equal(rows(node).length, 300, "the loaded set did not shrink");
});
