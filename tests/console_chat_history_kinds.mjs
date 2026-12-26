import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "./support/fake-dom.mjs";
import { api } from "../assets/console/js/core/api.js";
// api is mutated by the stubs below; keep the real functions for the URL test.
const realApi = { ...api };
import { el } from "../assets/console/js/core/dom.js";
import { mixedSessions, pageOf } from "./support/chat-sessions-fixture.mjs";
import { mountSidebar, _resetForTest } from "../assets/console/js/pages/chat/sidebar.js";
import { turnStore } from "../assets/console/js/pages/chat/turn-store.js";
import {
  HISTORY_KIND_KEY, HISTORY_RULES_KEY, HISTORY_SOURCE_KEY, loadHistoryRules, loadSendKey,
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

async function setup(t, { rules = withBot, kind, source, sessions = mixedSessions(), hold } = {}) {
  _resetForTest();
  globalThis.localStorage = memoryStorage({
    ...(rules && { [HISTORY_RULES_KEY]: JSON.stringify(rules) }),
    ...(kind && { [HISTORY_KIND_KEY]: kind }),
    ...(source && { [HISTORY_SOURCE_KEY]: source }),
  });
  const calls = [];
  api.projects = async () => ({ projects: [] });
  api.sessions = async (limit, offset, options = {}) => {
    calls.push({ limit, offset, ...options });
    if (hold) await hold(offset, options);
    return pageOf(sessions, { limit, offset, ...options });
  };
  api.sessionFacets = async () => { throw new Error("facets are stubbed per test"); };
  const chat = { isAlive: () => true, main: document.body, catalog: { aliases: [] }, resetToNewChat() {} };
  const sidebar = mountSidebar(chat);
  document.body.append(sidebar.node);
  t.after(() => { sidebar.cleanup(); sidebar.node.remove(); });
  await chat.loadSessions();
  return { chat, sidebar, calls, node: sidebar.node };
}

const rows = (node) => node.all("a").filter((a) => a.className.includes("chat-session-item"));
const named = (node, tag, text) => node.all(tag).find((n) => n.textContent === text);
const preferencesButton = (node) => node.all("button").find((b) => b.getAttribute("aria-label") === "Preferences");
const filterTrigger = (node) => node.all("button").find((b) => b.getAttribute("aria-label") === "Filter");
const filterItems = (node) => filterTrigger(node).parentElement.all("button").filter((b) => b.getAttribute("role")?.startsWith("menuitem"));
// The filter menu: open it, then pick the radio item with this label.
async function chooseKind(node, label) {
  await filterTrigger(node).click();
  await filterItems(node).find((b) => b.textContent === label).click();
}
const rangeOf = (node) => node.all("p").find((p) => p.className.includes("chat-history-range"));
const rulesRow = (node) => node.all("button").find((b) => b.className.includes("chat-rules-row"));
const placeholder = (node) => node.all("input").find((i) => i.getAttribute("aria-label") === "Search chats").getAttribute("placeholder");

test("the first request carries the kind, source and rules; Show more keeps them and pages by offset", async (t) => {
  const { node, calls } = await setup(t);
  assert.equal(calls.length, 1);
  assert.deepEqual(calls[0], {
    limit: 50, offset: 0, perProject: 50, q: "", kind: "mine", source: "all", autoOwners: ["briefing-bot"], autoAliases: [],
  });
  assert.equal(rows(node).length, 10, "the server already returned only what is Mine");
  assert.equal(rangeOf(node).hidden, true, "everything matching is loaded, so no range");
  assert.ok(!node.all("button").some((b) => b.textContent === "Show more"));
  await chooseKind(node, "All");
  const more = node.all("button").find((b) => b.textContent === "Show more");
  await more.click();
  assert.deepEqual(calls.at(-1), { limit: 50, offset: 50, q: "", kind: "all", source: "all", autoOwners: [], autoAliases: [] });
});

test("switching kind or source reloads from offset 0 with the new params", async (t) => {
  const { node, calls } = await setup(t);
  await chooseKind(node, "Automated");
  assert.deepEqual(calls.at(-1), {
    limit: 50, offset: 0, perProject: 50, q: "", kind: "auto", source: "all", autoOwners: ["briefing-bot"], autoAliases: [],
  });
  await chooseSource(node, "Cursor");
  assert.equal(calls.at(-1).offset, 0);
  assert.equal(calls.at(-1).source, "cursor");
  assert.equal(calls.at(-1).kind, "auto");
});

test("a response for the previous kind is ignored after a kind switch", async (t) => {
  const { node } = await setup(t, { kind: "all" });
  let release;
  api.sessions = (limit, offset, options) => {
    const page = pageOf(mixedSessions(), { limit, offset, ...options });
    return options.kind === "auto" ? new Promise((resolve) => { release = () => resolve(page); }) : Promise.resolve(page);
  };
  await chooseKind(node, "Automated");
  await chooseKind(node, "Mine");
  await flush();
  assert.equal(rows(node).length, 10);
  release();
  await flush();
  assert.equal(rows(node).length, 10, "the late Automated page was dropped");
  assert.equal(rangeOf(node).hidden, true);
});

test("rules saved while in Mine reload with the new auto_owners; in All they do not reload", async (t) => {
  const { node, calls } = await setup(t, { rules: null });
  await preferencesButton(node).click();
  await flush();
  let dialog = document.body.all("dialog")[0];
  dialog.all("label").find((l) => l.textContent.startsWith("briefing-bot (")).all("input")[0].checked = true;
  const before = calls.length;
  await dialog.all("form")[0].fire("submit", { preventDefault() {} });
  await flush();
  assert.deepEqual(loadHistoryRules().autoOwners, ["briefing-bot"]);
  assert.equal(calls.length, before + 1);
  assert.equal(calls.at(-1).offset, 0);
  assert.deepEqual(calls.at(-1).autoOwners, ["briefing-bot"]);
  assert.equal(document.body.all("dialog").length, 0);
  await chooseKind(node, "All");
  const inAll = calls.length;
  await preferencesButton(node).click();
  await flush();
  dialog = document.body.all("dialog")[0];
  await dialog.all("form")[0].fire("submit", { preventDefault() {} });
  await flush();
  assert.equal(calls.length, inAll, "rules do not change All");
});

test("the range line reads loaded of total while rows remain and hides once everything is loaded", async (t) => {
  const { node } = await setup(t, { kind: "all" });
  assert.equal(rangeOf(node).hidden, false);
  assert.equal(rangeOf(node).textContent, "50 of 710");
  const small = await setup(t, { kind: "all", sessions: mixedSessions().slice(0, 3) });
  assert.equal(rangeOf(small.node).hidden, true);
  assert.equal(rangeOf(small.node).textContent, "");
});

test("a filtered kind with nothing from the server says so", async (t) => {
  const { node } = await setup(t, { kind: "all", source: "grok" });
  assert.deepEqual(rows(node), []);
  assert.match(node.textContent, /No conversations of this kind\./);
  assert.ok(!/loaded/.test(node.textContent));
});

test("a new search starts from the first page and keeps the kind and rules", async (t) => {
  const { node, calls } = await setup(t);
  const input = node.all("input").find((i) => i.getAttribute("aria-label") === "Search chats");
  input.value = "旅行";
  await input.fire("input");
  await wait(250);
  await flush();
  assert.deepEqual(calls.at(-1), {
    limit: 50, offset: 0, perProject: 50, q: "旅行", kind: "mine", source: "all", autoOwners: ["briefing-bot"], autoAliases: [],
  });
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

test("automated rows show the registered label", async (t) => {
  const { node } = await setup(t, { kind: "auto" });
  assert.match(rows(node)[0].textContent, /^夕刊 · \d\d\/\d\d \d\d:\d\d/);
});

test("preferences dialog saves rules", async (t) => {
  const { node, calls } = await setup(t, { rules: null });
  assert.equal(rows(node).length, calls[0].limit);
  await preferencesButton(node).click();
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
});

test("preferences dialog offers Send with (Auto by default) and saves the choice for the composer", async (t) => {
  let hinted = 0;
  const { node, chat } = await setup(t, { rules: null });
  chat.syncSendKeyHint = () => { hinted += 1; };
  assert.equal(loadSendKey(), "auto");
  await preferencesButton(node).click();
  const dialog = document.body.all("dialog")[0];
  const select = dialog.all("select").find((node) => node.getAttribute("aria-label") === "Send message with");
  assert.deepEqual(select.all("option").map((option) => option.value), ["enter", "mod-enter", "auto"]);
  assert.deepEqual(select.all("option").map((option) => option.textContent), [
    "Enter (Shift+Enter for a new line)", "Ctrl+Enter (Enter for a new line)", "Enter, except on phones (Auto)"]);
  assert.equal(select.value, "auto");
  select.value = "mod-enter";
  await dialog.all("form")[0].fire("submit", { preventDefault() {} });
  assert.equal(loadSendKey(), "mod-enter");
  assert.equal(hinted, 1, "the composer is told so its hint updates without a reload");
});

test("the dialog is titled Chat settings, with New chats, Typing, notifications and History sections", async (t) => {
  const { node } = await setup(t, { rules: null });
  await preferencesButton(node).click();
  const dialog = document.body.all("dialog")[0];
  assert.equal(dialog.getAttribute("aria-label"), "Chat settings");
  assert.deepEqual(dialog.all("section").map((section) => section.getAttribute("aria-label")), ["New chats", "Typing", "Notifications on this device", "History"]);
  assert.match(dialog.textContent, /Name automated chats by/);
  assert.match(dialog.textContent, /For JSON titles, show this field instead, e\.g\. edition_label\./);
  dialog.remove();
});

test("Hide automated runs opens the sheet with a History section", async (t) => {
  const { node } = await setup(t, { rules: null });
  await rulesRow(node).click();
  const dialog = document.body.all("dialog")[0];
  assert.ok(dialog.all("section").some((section) => section.getAttribute("data-section") === "history"));
  dialog.remove();
});

test("an unreadable or unknown stored send key falls back to Auto", () => {
  assert.equal(loadSendKey({ getItem: () => "weird" }), "auto");
  assert.equal(loadSendKey({ getItem: () => { throw new Error("denied"); } }), "auto");
});

test("the Hide automated runs row shows only without saved rules and when other owners are loaded", async (t) => {
  const open = await setup(t, { rules: null });
  assert.equal(rulesRow(open.node).hidden, false);
  await rulesRow(open.node).click();
  assert.equal(document.body.all("dialog").length, 1);
  document.body.all("dialog")[0].remove();
  const saved = await setup(t);
  assert.equal(rulesRow(saved.node).hidden, true);
  const mine = mixedSessions().filter((item) => item.owners.every((o) => o === "admin"));
  const own = await setup(t, { rules: null, sessions: mine });
  assert.equal(rulesRow(own.node).hidden, true);
});

test("the filter is an icon button with a menu of Mine, Automated and All and a link to the rules", async (t) => {
  const { node } = await setup(t, { kind: "auto" });
  const trigger = filterTrigger(node);
  assert.equal(trigger.getAttribute("aria-haspopup"), "menu");
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  assert.equal(trigger.getAttribute("data-filtered"), "", "the dot shows while the kind is not Mine");
  await trigger.click();
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
  const items = filterItems(node);
  assert.deepEqual(items.map((b) => b.textContent), [
    "Mine", "Automated", "All", "All", "Kotoyose", "Claude Code", "Codex", "Cursor", "Grok", "Choose automated runs…"]);
  assert.deepEqual(items.map((b) => b.getAttribute("role")), [...Array(9).fill("menuitemradio"), "menuitem"]);
  assert.deepEqual(items.map((b) => b.getAttribute("aria-checked")),
    ["false", "true", "false", "true", "false", "false", "false", "false", "false", null]);
  assert.ok(trigger.parentElement.all("div").some((d) => d.textContent === "Source"), "the source group is headed");
  await items[0].click();
  assert.equal(trigger.getAttribute("aria-expanded"), "false", "picking closes the menu");
  assert.equal(globalThis.localStorage.getItem(HISTORY_KIND_KEY), "mine");
  assert.equal(trigger.getAttribute("data-filtered"), null, "no dot for Mine");
  assert.equal(placeholder(node), "Search");
  await chooseKind(node, "All");
  assert.equal(globalThis.localStorage.getItem(HISTORY_KIND_KEY), "all");
  assert.equal(placeholder(node), "Search all");
  await chooseKind(node, "Automated");
  assert.equal(placeholder(node), "Search automated");
});

test("Choose automated runs opens Preferences", async (t) => {
  const { node } = await setup(t, { rules: null });
  await filterTrigger(node).click();
  await filterItems(node).find((b) => b.textContent === "Choose automated runs…").click();
  assert.equal(document.body.all("dialog").length, 1);
  document.body.all("dialog")[0].remove();
});

test("a chat row is one line; its model and time are in the hover title", async (t) => {
  const { node } = await setup(t, { kind: "auto" });
  const row = rows(node)[0];
  assert.equal(row.all("div").filter((d) => d.className.includes("chat-session-meta")).length, 0);
  assert.equal(row.all("div").filter((d) => d.className === "chat-session-head").length, 1);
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

test("the rules row treats empty saved rules as no rules", async (t) => {
  const empty = await setup(t, { rules: { autoOwners: [], autoAliases: [], labelFields: ["edition_label"] } });
  assert.equal(rulesRow(empty.node).hidden, false, "saving only the send key stores empty rules and keeps the row");
  const onlyAliases = await setup(t, { rules: { autoOwners: [], autoAliases: ["secretary-briefing"] } });
  assert.equal(rulesRow(onlyAliases.node).hidden, true);
  const onlyOwners = await setup(t, { rules: withBot });
  assert.equal(rulesRow(onlyOwners.node).hidden, true);
});

test("Automated models counts only conversations with no owner and says so", async (t) => {
  const all = mixedSessions();
  const sessions = [...all.filter((item) => item.owners.includes("briefing-bot")).slice(0, 3),
    ...all.filter((item) => item.owners.length === 0)];
  const { node } = await setup(t, { rules: { autoAliases: ["ghost-model"] }, kind: "all", sessions });
  await preferencesButton(node).click();
  const dialog = document.body.all("dialog")[0];
  const labels = dialog.all("label").map((l) => l.textContent);
  assert.ok(!labels.some((text) => text.startsWith("secretary-briefing")), "owned (bot) conversations are not counted");
  assert.ok(labels.includes("local-claude (3)"), "only the three ownerless conversations are counted");
  assert.ok(labels.includes("ghost-model (0)"), "a saved rule that is not seen stays listed");
  assert.match(dialog.textContent, /Models without a source/);
  assert.match(dialog.textContent, /Chats started by the sources you check go to Automated, so Mine shows only yours\./);
  dialog.remove();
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

test("the filter menu closes on a view switch and on cleanup, and drops its outside-click listener", async (t) => {
  const { node, sidebar } = await setup(t, { rules: null });
  const trigger = filterTrigger(node);
  const active = new Set();
  const { addEventListener, removeEventListener } = document;
  document.addEventListener = (name, ...rest) => { if (name === "pointerdown") active.add(rest[0]); addEventListener(name, ...rest); };
  document.removeEventListener = (name, ...rest) => { if (name === "pointerdown") active.delete(rest[0]); removeEventListener(name, ...rest); };
  t.after(() => { document.addEventListener = addEventListener; document.removeEventListener = removeEventListener; });
  const outside = () => active.size;
  const before = outside();
  await trigger.click();
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
  assert.equal(outside(), before + 1);
  sidebar.syncFocus({ render: false });
  assert.equal(trigger.getAttribute("aria-expanded"), "false", "a view switch closes it");
  assert.equal(outside(), before, "and removes the listener");
  await trigger.click();
  sidebar.cleanup();
  assert.equal(trigger.getAttribute("aria-expanded"), "false", "cleanup closes it too");
  assert.equal(outside(), before);
});

test("Chat settings opened at History puts the focus in History, not on the first field", async (t) => {
  const { openChatPreferencesDialog } = await import("../assets/console/js/pages/chat/chat-preferences-dialog.js");
  const root = el("main");
  document.body.append(root);
  const close = openChatPreferencesDialog(root, { sessions: mixedSessions(), catalog: { aliases: [] }, rules: null, onSave() {}, section: "history" });
  t.after(() => { close(); root.remove(); });
  const history = root.all("section").find((section) => section.getAttribute("data-section") === "history");
  assert.ok(history.all("input").includes(document.activeElement), "the focus is inside History");
});

// The Source group follows the three kinds; choose by position so the two "All" items stay distinct.
async function chooseSource(node, label) {
  await filterTrigger(node).click();
  await filterItems(node).slice(3, 9).find((b) => b.textContent === label).click();
}
const titles = (node) => rows(node).map((a) => a.all("span").find((s) => s.className.includes("chat-session-title")).textContent);
const badgeOf = (row) => row.all("span").find((s) => s.className.includes("chat-session-source"));
// Rows 0-4: this host's Claude Code and Cursor, a child's Codex, and two that Kotoyose ran itself.
function importedSet() {
  const all = mixedSessions();
  const pick = (title) => all.find((item) => item.title === title);
  return [pick("旅行の計画"), pick("読書メモ"), pick("料理のメモ"), pick("買い物リスト"), pick("週末の予定")];
}

test("the Source filter narrows the list, combines with the kind, and is remembered", async (t) => {
  const { node } = await setup(t, { kind: "all", sessions: importedSet() });
  assert.equal(rows(node).length, 5);
  await chooseSource(node, "Cursor");
  assert.deepEqual(titles(node), ["読書メモ"]);
  assert.equal(globalThis.localStorage.getItem(HISTORY_SOURCE_KEY), "cursor");
  assert.equal(filterTrigger(node).getAttribute("data-filtered"), "", "the dot shows for a source even with kind All");
  await chooseSource(node, "Codex");
  assert.deepEqual(titles(node), ["料理のメモ"], "a child's import counts as its tool");
  await chooseSource(node, "Kotoyose");
  assert.deepEqual(titles(node).sort(), ["買い物リスト", "週末の予定"].sort());
  // AND with the kind: Mine drops nothing here (no rules match), Automated leaves nothing.
  await chooseKind(node, "Automated");
  assert.deepEqual(titles(node), []);
  await chooseKind(node, "Mine");
  await chooseSource(node, "All");
  assert.equal(rows(node).length, 5);
  assert.equal(filterTrigger(node).getAttribute("data-filtered"), null, "Mine and All sources: no dot");
});

test("a stored source is applied at mount and an unknown one falls back to All", async (t) => {
  const stored = await setup(t, { kind: "all", source: "claude", sessions: importedSet() });
  assert.deepEqual(titles(stored.node), ["旅行の計画"]);
  const unknown = await setup(t, { kind: "all", source: "vim", sessions: importedSet() });
  assert.equal(rows(unknown.node).length, 5);
});

test("imported rows carry a quiet label with the child's name in its tooltip; Kotoyose rows have none", async (t) => {
  const { node } = await setup(t, { kind: "all", sessions: importedSet() });
  const byTitle = Object.fromEntries(rows(node).map((row, i) => [titles(node)[i], row]));
  assert.equal(badgeOf(byTitle["旅行の計画"]).textContent, "Claude Code");
  assert.equal(badgeOf(byTitle["旅行の計画"]).getAttribute("title"), "Claude Code");
  assert.equal(badgeOf(byTitle["読書メモ"]).textContent, "Cursor");
  assert.equal(badgeOf(byTitle["料理のメモ"]).textContent, "Codex");
  assert.equal(badgeOf(byTitle["料理のメモ"]).getAttribute("title"), "Codex · from laptop");
  assert.equal(badgeOf(byTitle["買い物リスト"]), undefined);
  // The badge sits right after the title inside the head row, so the title is what ellipsizes.
  const head = byTitle["旅行の計画"].all("div").find((d) => d.className.includes("chat-session-head"));
  const classes = head.children.map((c) => c.className);
  assert.ok(classes.findIndex((c) => c.includes("chat-session-source")) === classes.findIndex((c) => c.includes("chat-session-title")) + 1);
});

test("a source with no matches shows the empty text and no Show more", async (t) => {
  const missed = await setup(t, { kind: "all", source: "grok" });
  assert.deepEqual(titles(missed.node), []);
  assert.equal(missed.calls.length, 1, "no extra pages are chased");
  assert.ok(!missed.node.all("button").some((b) => b.textContent === "Show more"));
});

test("the dialog counts come from the facets endpoint and keep saved rules at 0", async (t) => {
  const { node } = await setup(t, { rules: { autoOwners: ["old-bot"], autoAliases: [] } });
  api.sessionFacets = async () => ({
    owners: [{ name: "briefing-bot", count: 700 }, { name: "admin", count: 9 }],
    models: [{ name: "gpt-x", count: 4 }],
  });
  await preferencesButton(node).click();
  await flush();
  const dialog = document.body.all("dialog")[0];
  const labels = dialog.all("label").map((l) => l.textContent);
  assert.ok(labels.includes("briefing-bot (700)"));
  assert.ok(labels.includes("old-bot (0)"));
  assert.ok(labels.includes("gpt-x (4)"));
  assert.ok(!labels.some((text) => text.startsWith("admin (")));
  dialog.remove();
});

test("the dialog falls back to the loaded rows when the facets request fails", async (t) => {
  const { node } = await setup(t, { rules: null });
  await preferencesButton(node).click();
  await flush();
  const dialog = document.body.all("dialog")[0];
  assert.ok(dialog.all("label").some((l) => l.textContent.startsWith("briefing-bot (")));
  dialog.remove();
});

test("the dialog hints say there is nothing yet when the facets are empty", async (t) => {
  const { node } = await setup(t, { rules: null });
  api.sessionFacets = async () => ({ owners: [], models: [] });
  await preferencesButton(node).click();
  await flush();
  const dialog = document.body.all("dialog")[0];
  assert.match(dialog.textContent, /No other sources yet\./);
  assert.match(dialog.textContent, /No models without a source yet\./);
  dialog.remove();
});

test("api.sessions builds the query string and api.sessionFacets its path", async () => {
  const urls = [];
  const original = globalThis.fetch;
  globalThis.fetch = async (url) => {
    urls.push(String(url));
    return { ok: true, status: 200, headers: { get: () => "application/json" }, json: async () => ({}), text: async () => "{}" };
  };
  try {
    await realApi.sessions(50, 0, { q: " a ", kind: "mine", source: "cursor", autoOwners: ["x", "y"], autoAliases: ["m"] });
    await realApi.sessions(50, 0, { kind: "all", source: "all", autoOwners: ["x"] });
    await realApi.sessions(50, 50, { kind: "auto", autoOwners: [], autoAliases: [] });
    await realApi.sessions();
    await realApi.sessionFacets();
  } finally { globalThis.fetch = original; }
  const query = (url) => Object.fromEntries(new URL(url, "http://x").searchParams);
  assert.deepEqual(query(urls[0]), { limit: "50", offset: "0", q: "a", kind: "mine", source: "cursor", auto_owners: "x,y", auto_aliases: "m" });
  assert.deepEqual(query(urls[1]), { limit: "50", offset: "0" }, "All carries no kind, source or rules");
  assert.deepEqual(query(urls[2]), { limit: "50", offset: "50", kind: "auto" }, "empty rule lists are omitted");
  assert.deepEqual(query(urls[3]), { limit: "100", offset: "0" });
  assert.ok(urls[4].includes("/admin/session-facets"));
});

// Holds every offset-0 request for one kind until released, so a reload can be observed mid-flight.
function holdKind(kind, sessions = mixedSessions()) {
  const held = { release: null };
  api.sessions = (limit, offset, options) => {
    const page = pageOf(sessions, { limit, offset, ...options });
    return options.kind === kind
      ? new Promise((resolve) => { held.release = () => resolve(page); }) : Promise.resolve(page);
  };
  return held;
}

test("while a changed view reloads there is no old Show more, range, rows or empty text", async (t) => {
  const { node, chat } = await setup(t, { kind: "all" });
  assert.ok(node.all("button").some((b) => b.textContent === "Show more"));
  const held = holdKind("auto");
  await chooseKind(node, "Automated");
  assert.deepEqual(rows(node), []);
  assert.ok(!node.all("button").some((b) => b.textContent === "Show more"));
  assert.equal(rangeOf(node).hidden, true);
  chat.renderSessionList();
  assert.match(node.textContent, /Loading…/);
  assert.ok(!/No conversations/.test(node.textContent), "a status re-render does not flash the empty text");
  held.release();
  await flush();
  assert.equal(rows(node).length, 50);
  assert.equal(rangeOf(node).textContent, "50 of 700");
});

test("Show more clicked inside the search debounce window restarts from offset 0", async (t) => {
  const { node, calls } = await setup(t, { kind: "all" });
  const input = node.all("input").find((i) => i.getAttribute("aria-label") === "Search chats");
  input.value = "夕刊";
  await input.fire("input");
  await node.all("button").find((b) => b.textContent === "Show more").click();
  await flush();
  assert.equal(calls.at(-1).offset, 0);
  assert.equal(calls.at(-1).q, "夕刊");
  assert.ok(rows(node).length <= 50, "the old rows were not appended to");
  await wait(250);
});

test("a finished kind switch scrolls the list back to the top", async (t) => {
  const { node } = await setup(t, { kind: "all" });
  const list = node.all("div").find((d) => d.className.includes("chat-sidebar-list"));
  list.scrollTop = 400;
  await chooseKind(node, "Automated");
  await flush();
  assert.equal(list.scrollTop, 0);
});

test("server rows are shown as returned; only unsaved rows get the local filter", async (t) => {
  // A bot-owned row is Automated locally, but the server returned it for Mine: it must still show.
  const bot = mixedSessions().find((item) => item.owners.length === 1 && item.owners[0] === "briefing-bot");
  const { node, chat } = await setup(t, { kind: "mine", sessions: [] });
  api.sessions = async () => ({ items: [bot], total: 1 });
  await chat.loadSessions();
  assert.equal(rows(node).length, 1, "drift between client and server rules cannot hide a returned row");
});

test("saving only the label fields redraws without a reload", async (t) => {
  const { node, calls } = await setup(t);
  await preferencesButton(node).click();
  await flush();
  const dialog = document.body.all("dialog")[0];
  const field = dialog.all("input").find((i) => i.getAttribute("aria-label") === "Name automated chats by");
  field.value = "edition_label";
  const before = calls.length;
  await dialog.all("form")[0].fire("submit", { preventDefault() {} });
  await flush();
  assert.equal(calls.length, before);
});

test("Chat settings opens at once and updates the counts in place when facets arrive", async (t) => {
  const { node } = await setup(t, { rules: null });
  let arrive;
  api.sessionFacets = () => new Promise((resolve) => { arrive = () => resolve({
    owners: [{ name: "briefing-bot", count: 700 }, { name: "zeta-bot", count: 2 }], models: [] }); });
  await preferencesButton(node).click();
  const dialog = document.body.all("dialog")[0];
  assert.ok(dialog, "no wait for the request");
  const box = () => dialog.all("label").find((l) => l.textContent.startsWith("briefing-bot ("));
  assert.ok(box().textContent !== "briefing-bot (700)");
  box().all("input")[0].checked = true;
  arrive();
  await flush();
  assert.equal(box().textContent, "briefing-bot (700)");
  assert.equal(box().all("input")[0].checked, true, "a box ticked meanwhile stays ticked");
  assert.ok(dialog.all("label").some((l) => l.textContent === "zeta-bot (2)"));
  dialog.remove();
});

test("late facets are dropped when another dialog took over", async (t) => {
  const { node } = await setup(t, { rules: null });
  let arrive;
  api.sessionFacets = () => new Promise((resolve) => { arrive = () => resolve({ owners: [{ name: "late-bot", count: 1 }], models: [] }); });
  await preferencesButton(node).click();
  const first = document.body.all("dialog")[0];
  await preferencesButton(node).click();
  const second = document.body.all("dialog").at(-1);
  arrive();
  await flush();
  assert.ok(!first.all("label").some((l) => l.textContent.startsWith("late-bot")), "the superseded sheet is untouched");
  assert.ok(second.all("label").some((l) => l.textContent.startsWith("late-bot")), "the current sheet gets them");
  document.body.all("dialog").forEach((d) => d.remove());
});

test("a failed reload for a changed view shows an error, not the old view's rows or Show more", async (t) => {
  const { node, chat } = await setup(t, { kind: "all" });
  assert.equal(rows(node).length, 50);
  api.sessions = async () => { throw new Error("down"); };
  await chooseKind(node, "Automated");
  await flush();
  assert.deepEqual(rows(node), []);
  assert.match(node.textContent, /Couldn't load conversations\./);
  assert.ok(!node.all("button").some((b) => b.textContent === "Show more"));
  assert.equal(rangeOf(node).hidden, true);
  api.sessions = async (limit, offset, options) => pageOf(mixedSessions(), { limit, offset, ...options });
  await chat.loadSessions();
  await flush();
  assert.equal(rows(node).length, 50, "the next refresh recovers");
  assert.ok(!/Couldn't load/.test(node.textContent));
});

test("a transient failure of a reload for the same view keeps the list", async (t) => {
  const { node, chat } = await setup(t, { kind: "all" });
  api.sessions = async () => { throw new Error("down"); };
  await chat.loadSessions();
  await flush();
  assert.equal(rows(node).length, 50);
});

test("late facets do nothing after the sheet closed itself", async (t) => {
  const { node } = await setup(t, { rules: null });
  let arrive;
  api.sessionFacets = () => new Promise((resolve) => { arrive = () => resolve({ owners: [{ name: "late-bot", count: 1 }], models: [] }); });
  await preferencesButton(node).click();
  const dialog = document.body.all("dialog")[0];
  await dialog.all("form")[0].fire("submit", { preventDefault() {} });
  await flush();
  const labelsBefore = dialog.all("label").length;
  arrive();
  await flush();
  assert.equal(dialog.all("label").length, labelsBefore, "the detached sheet was not updated");
});

// Two listed rows; "older" is bot-owned, so only the server's answer (not the local Mine filter) keeps it listed.
const twoRows = () => [
  { conversation_key: "chat:newer", title: "newer", owners: ["admin"], last_seen_at: "2026-01-02T00:00:00+00:00" },
  { conversation_key: "chat:older", title: "older", owners: ["briefing-bot"], last_seen_at: "2026-01-01T00:00:00+00:00" },
];
const shownOrder = (node) => rows(node).map((row) => row.all("span").find((s) => s.className === "chat-session-title").textContent);

async function setupTurns(t) {
  turnStore._resetForTest();
  const view = await setup(t, { sessions: [] });
  api.sessions = async () => ({ items: twoRows(), total: 2 });
  await view.chat.loadSessions();
  t.after(() => turnStore._resetForTest());
  return view;
}

test("sending in a listed conversation moves it up at once", async (t) => {
  const { node, chat } = await setupTurns(t);
  api.chatStream = () => new Promise(() => {});
  turnStore.start({ conversationKey: "chat:older", body: {}, prompt: "hi" });
  chat.renderSessionList();
  assert.deepEqual(shownOrder(node), ["older", "newer"]);
});

test("a turn picked up from the Host is placed by its start time and stays there after it ends", async (t) => {
  const { node } = await setupTurns(t);
  let finish;
  api.attachTurn = () => new Promise((resolve) => {
    finish = () => resolve(new Response("data: [DONE]\n\n", { headers: { "content-type": "text/event-stream" } }));
  });
  const turn = (startedAt) => ({
    turn_id: `t-${startedAt}`, conversation_key: "chat:older", interaction_id: 7, status: "running", started_at: startedAt,
  });
  api.chatTurns = async () => ({ turns: [turn("2025-12-31T00:00:00Z")] });
  await turnStore.syncActiveTurns();
  assert.deepEqual(shownOrder(node), ["newer", "older"], "finding an old turn moves nothing");
  turnStore.forget("chat:older");
  api.chatTurns = async () => ({ turns: [turn("2026-01-03T00:00:00.123456789Z")] });
  await turnStore.syncActiveTurns();
  assert.deepEqual(shownOrder(node), ["older", "newer"]);
  finish();
  await flush();
  assert.equal(turnStore.get("chat:older").status, "done_unread");
  assert.deepEqual(shownOrder(node), ["older", "newer"], "the list has not been read again yet");
});
