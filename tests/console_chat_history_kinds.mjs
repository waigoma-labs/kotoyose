import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "./support/fake-dom.mjs";
import { api } from "../assets/console/js/core/api.js";
import { el } from "../assets/console/js/core/dom.js";
import { mixedSessions, pageOf } from "./support/chat-sessions-fixture.mjs";
import { mountSidebar, _resetForTest } from "../assets/console/js/pages/chat/sidebar.js";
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
const preferencesButton = (node) => node.all("button").find((b) => b.getAttribute("aria-label") === "Preferences");
const filterTrigger = (node) => node.all("button").find((b) => b.getAttribute("aria-label") === "Filter");
const filterItems = (node) => filterTrigger(node).parentElement.all("button").filter((b) => b.getAttribute("role")?.startsWith("menuitem"));
// The filter menu: open it, then pick the radio item with this label.
async function chooseKind(node, label) {
  await filterTrigger(node).click();
  await filterItems(node).find((b) => b.textContent === label).click();
}
const rulesRow = (node) => node.all("button").find((b) => b.className.includes("chat-rules-row"));
const placeholder = (node) => node.all("input").find((i) => i.getAttribute("aria-label") === "Search chats").getAttribute("placeholder");

test("mine view keeps paging when the first page is all automated", async (t) => {
  const { node, calls } = await setup(t);
  await flush();
  assert.equal(rows(node).length, 4, "the console-owned conversations show after the auto-loads");
  const more = node.all("button").find((b) => b.textContent === "Show more");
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
  await chooseKind(node, "Automated");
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
  await chooseKind(node, "Automated");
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
  assert.match(node.textContent, /4 shown · 300 of 710 loaded/);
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

test("the dialog is titled Chat settings, with New chats, Typing and History sections", async (t) => {
  const { node } = await setup(t, { rules: null });
  await preferencesButton(node).click();
  const dialog = document.body.all("dialog")[0];
  assert.equal(dialog.getAttribute("aria-label"), "Chat settings");
  assert.deepEqual(dialog.all("section").map((section) => section.getAttribute("aria-label")), ["New chats", "Typing", "History"]);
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

test("a source filter pages on until it finds matches, within the same budget", async (t) => {
  // The one Claude Code import sits past the first page; paging reaches it.
  const found = await setup(t, { kind: "all", source: "claude" });
  await flush();
  assert.ok(titles(found.node).includes("旅行の計画"));
  // No Grok import exists: the search spends its 5 extra pages (300 rows), then stops with Show more left.
  const missed = await setup(t, { kind: "all", source: "grok" });
  await flush();
  assert.equal(missed.calls.length, 6);
  assert.deepEqual(titles(missed.node), []);
  assert.match(missed.node.textContent, /No conversations of this kind in the 300 loaded\./);
  assert.ok(missed.node.all("button").some((b) => b.textContent === "Show more"));
});
