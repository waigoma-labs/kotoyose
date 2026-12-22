// Opt-in focus view: the toggle keeps the composer and the running stream, and the choice follows the chat page.
import assert from "node:assert/strict";
import { test as nodeTest } from "node:test";
import { pathToFileURL } from "node:url";
import { join } from "node:path";
import { withChatCatalog } from "./support/chat-catalog.mjs";
import { installFakeDom, flush } from "./support/fake-dom.mjs";

installFakeDom();
globalThis.location = { hash: "#/chat", pathname: "/admin/ui", search: "", assign() {} };
globalThis.history = { replaceState() {} };

function memoryStorage() {
  const map = new Map();
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => { map.set(k, String(v)); },
    removeItem: (k) => { map.delete(k); },
    clear: () => { map.clear(); },
  };
}
globalThis.sessionStorage = memoryStorage();

const consoleDir = join(process.cwd(), "assets/console");
const load = (mod) => import(pathToFileURL(join(consoleDir, "js", mod)));
const { api } = await load("core/api.js");
const { el } = await load("core/dom.js");
const { renderChat } = await load("pages/chat/index.js");
const { turnStore } = await load("pages/chat/turn-store.js");
const { _resetForTest: resetDrafts } = await load("pages/chat/draft-store.js");
const { FOCUS_MODE_KEY, readFocusMode, clearFocusUnlessChat } = await load("pages/chat/focus-mode.js");
const { DEFAULT_ALIAS_KEY, HISTORY_RULES_KEY, loadDefaultAlias, saveDefaultAlias } = await load("pages/chat/chat-preferences.js");
const { _resetForTest: resetSidebar } = await load("pages/chat/sidebar.js");

const main = el("main");
document.body.append(main);
const html = document.documentElement;
const config = {
  aliases: { "local-claude": { connection: "r-claude", place: "local", cwd: "/tmp/ws" } },
  connections: { "r-claude": { driver: "claude.agent-sdk" } },
  pools: {},
};
const test = withChatCatalog(nodeTest, api, config);
const KEY = "chat:focus-1";

function controlledSse() {
  const encoder = new TextEncoder();
  let controller;
  const response = new Response(new ReadableStream({ start(c) { controller = c; } }), {
    status: 200, headers: { "x-kotoyose-turn-id": "t-focus" },
  });
  return {
    response,
    push: (frame, id) => controller.enqueue(encoder.encode(`id: ${id}\ndata: ${JSON.stringify(frame)}\n\n`)),
    close: () => { try { controller.close(); } catch { /* already closed */ } },
  };
}

function reset(stored) {
  globalThis.localStorage = memoryStorage();
  if (stored) globalThis.localStorage.setItem(FOCUS_MODE_KEY, stored);
  html.removeAttribute("data-chat-focus");
  globalThis.sessionStorage.clear();
  turnStore._resetForTest();
  api.sessions = async () => ({ items: [], total: 0 });
  api.sessionDetail = async () => ({ title: "Chat", turns: [] });
  api.interactionEvents = async () => ({ items: [] });
  api.chatTurns = async () => ({ turns: [] });
  api.attachTurn = async () => controlledSse().response;
  api.handoffPreview = async () => ({ handoff_turns_included: 0, handoff_turns_total: 0, preview_bytes: 0, handoff_truncated: false });
}

// The one view switch, in the chat list pane's top row (both views).
const headerRadio = (view) => main.all("div").find((d) => d.className.split(" ").includes("chat-view-switch"))
  .all("button").find((b) => b.getAttribute("data-view") === view);
const viewIs = (view) => headerRadio(view).getAttribute("aria-checked") === "true";
const button = (root, cls) => root.all("button").find((b) => b.className.split(" ").includes(cls));
const assistantTexts = (root) => root.all("article").filter((a) => a.className.includes("chat-msg--assistant"))
  .map((a) => a.textContent);

test("focus toggle keeps the textarea and the stream", async () => {
  reset();
  const stream = controlledSse();
  try {
  let streamCalls = 0;
  let key = null;
  api.chatStream = async (_body, opts) => { streamCalls += 1; key = opts.conversationKey; return stream.response; };
  let attachCalls = 0;
  api.attachTurn = async () => { attachCalls += 1; return controlledSse().response; };
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  const first = main.all("textarea")[0];
  first.value = "Count";
  await first.fire("input");
  await main.all("form").at(-1).fire("submit", { preventDefault() {} });
  await flush();
  stream.push({ object: "kotoyose.event", kind: "turn_started", turn_id: "t-focus", interaction_id: 7, conversation_key: key }, 0);
  stream.push({ choices: [{ delta: { content: "live" } }] }, 1);
  await flush();
  assert.deepEqual(assistantTexts(main).filter((t) => t.includes("live")).length, 1);

  const textarea = main.all("textarea")[0];
  textarea.value = "変換中の文字";
  textarea.selectionStart = 3;
  const toggle = headerRadio("focus");
  const switchNode = toggle.parentElement;
  assert.equal(switchNode.getAttribute("role"), "radiogroup");
  assert.deepEqual(switchNode.children.map((b) => [b.getAttribute("role"), b.getAttribute("aria-label")]),
    [["radio", "Console view"], ["radio", "Focus view"]]);
  assert.equal(viewIs("console"), true);
  assert.equal(viewIs("focus"), false);
  const streamBefore = streamCalls;
  const attachBefore = attachCalls;
  await toggle.fire("click");
  assert.equal(html.getAttribute("data-chat-focus"), "");
  assert.equal(viewIs("focus"), true);
  assert.equal(viewIs("console"), false);
  assert.equal(globalThis.localStorage.getItem(FOCUS_MODE_KEY), "1");
  assert.equal(main.all("textarea")[0], textarea);
  assert.equal(textarea.value, "変換中の文字");
  assert.equal(textarea.selectionStart, 3);
  await headerRadio("console").fire("click");
  assert.equal(html.getAttribute("data-chat-focus"), null);
  assert.equal(main.all("textarea")[0], textarea);
  assert.equal(streamCalls, streamBefore);
  assert.equal(attachCalls, attachBefore);
  assert.equal(assistantTexts(main).filter((t) => t.includes("live")).length, 1, "output is not drawn twice");
  cleanup();
  } finally { stream.close(); }
});

test("focus survives navigation within chat", async () => {
  reset("1");
  const cleanup1 = await renderChat(main, { config, rest: [] });
  await flush();
  assert.equal(html.getAttribute("data-chat-focus"), "");
  cleanup1();
  assert.equal(html.getAttribute("data-chat-focus"), "", "the chat page's own teardown leaves the attribute alone");
  clearFocusUnlessChat("dashboard"); // the router's navigate hook
  assert.equal(html.getAttribute("data-chat-focus"), null, "leaving the chat page drops the attribute");
  assert.equal(readFocusMode(globalThis.localStorage), true, "the saved choice stays");
  main.replaceChildren();
  const cleanup2 = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(html.getAttribute("data-chat-focus"), "");
  assert.equal(viewIs("focus"), true);
  cleanup2();
});

test("chat to chat keeps focus on while the next conversation is still loading", async () => {
  reset("1");
  const gate = () => { let release; const promise = new Promise((resolve) => { release = resolve; }); return { promise, release }; };
  const pendingA = gate();
  const pendingB = gate();
  api.sessionDetail = async (key) => { await (key === "chat:a" ? pendingA : pendingB).promise; return { title: key, turns: [] }; };
  const loadA = renderChat(main, { config, rest: ["chat:a"] });
  await flush();
  assert.equal(html.getAttribute("data-chat-focus"), "");
  // The router runs A's teardown (if A had mounted) and then loads B; A's late teardown must not clear B's view.
  const loadB = renderChat(main, { config, rest: ["chat:b"] });
  await flush();
  assert.equal(html.getAttribute("data-chat-focus"), "");
  pendingA.release();
  const cleanupA = await loadA;
  cleanupA();
  assert.equal(html.getAttribute("data-chat-focus"), "", "a late teardown of A does not clear the attribute");
  pendingB.release();
  const cleanupB = await loadB;
  await flush();
  assert.equal(html.getAttribute("data-chat-focus"), "");
  assert.equal(viewIs("focus"), true);
  cleanupB();
});

test("focus defaults to off when storage throws", async () => {
  reset();
  globalThis.localStorage = { getItem() { throw new Error("denied"); }, setItem() { throw new Error("full"); } };
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  assert.equal(html.getAttribute("data-chat-focus"), null);
  await headerRadio("focus").fire("click");
  assert.equal(html.getAttribute("data-chat-focus"), "", "switches for this page even if saving fails");
  cleanup();
});

const tabButtons = () => main.all("button").filter((b) => b.getAttribute("role") === "tab");
const selectedTab = () => tabButtons().find((b) => b.getAttribute("aria-selected") === "true").textContent;
const tablist = () => main.all("div").find((d) => d.getAttribute("role") === "tablist");

test("the focus view shows the tabs of a conversation on their own row under the header", async () => {
  reset("1");
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const header = main.all("header").find((h) => h.className.includes("chat-header"));
  const stage = main.all("section").find((s) => s.className.includes("chat-stage"));
  assert.equal(tablist().hidden, false);
  assert.equal(tablist().parent, stage, "the tab list is its own row in the stage, not part of the header");
  assert.equal(stage.children.indexOf(tablist()), stage.children.indexOf(header) + 1, "directly under the header");
  const order = header.children.map((child) => child.className.split(" ").find((name) => name.startsWith("chat-header-")));
  assert.deepEqual(order, ["chat-header-left", "chat-header-right"], "the header keeps the title and its controls");
  assert.deepEqual(tabButtons().map((b) => b.textContent), ["Chat", "Trajectory", "Context"]);
  assert.equal(main.all("button").some((b) => b.getAttribute("aria-label") === "Details"), false, "there is no Details toggle any more");
  await tabButtons().find((b) => b.textContent === "Trajectory").fire("click");
  assert.equal(selectedTab(), "Trajectory");
  assert.equal(main.all("div").find((d) => d.getAttribute("id") === "chat-panel-trajectory").hidden, false);
  // The console view keeps the same row.
  await headerRadio("console").fire("click");
  assert.equal(tablist().parent, stage);
  assert.equal(stage.children.indexOf(tablist()), stage.children.indexOf(header) + 1);
  assert.equal(tablist().hidden, false);
  cleanup();
});

test("a new chat has no tabs in the focus view, and they come with the conversation", async () => {
  reset("1");
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  assert.equal(tablist().hidden, true, "nothing to switch between yet");
  cleanup();
  main.replaceChildren();
  const cleanupOpen = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(tablist().hidden, false);
  await tabButtons().find((b) => b.textContent === "Context").fire("click");
  await main.all("button").find((b) => b.className.includes("chat-focus-action") && b.textContent === "New chat").fire("click");
  await flush();
  assert.equal(tablist().hidden, true, "New chat hides them again");
  assert.equal(selectedTab(), "Chat", "and starts on the Chat tab");
  cleanupOpen();
});

test("the context ring selects the Context tab in the focus view and the console view", async () => {
  for (const stored of ["1", undefined]) {
    reset(stored);
    const cleanup = await renderChat(main, { config, rest: [KEY] });
    await flush();
    const meter = main.all("button").find((b) => b.className.split(" ").includes("chat-context-meter"));
    await meter.fire("click");
    assert.equal(selectedTab(), "Context");
    assert.equal(main.all("div").find((d) => d.getAttribute("id") === "chat-panel-context").hidden, false);
    cleanup();
    main.replaceChildren();
  }
});

const panel = (id) => main.all("div").find((d) => d.getAttribute("id") === `chat-panel-${id}`);
const savedTab = (key) => globalThis.sessionStorage.getItem(`kotoyose.chat.tab:${key}`);

test("a saved Trajectory tab shows in the focus view, and the tab survives a change of view", async () => {
  reset("1");
  globalThis.sessionStorage.setItem(`kotoyose.chat.tab:${KEY}`, "trajectory");
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(panel("trajectory").hidden, false);
  assert.equal(panel("chat").hidden, true);
  assert.equal(selectedTab(), "Trajectory");
  await headerRadio("console").fire("click");
  assert.equal(panel("trajectory").hidden, false, "the console view keeps it");
  await headerRadio("focus").fire("click");
  assert.equal(panel("trajectory").hidden, false);
  assert.equal(savedTab(KEY), "trajectory");
  cleanup();
});

test("navigating to another page clears focus at once", () => {
  html.setAttribute("data-chat-focus", "");
  clearFocusUnlessChat("chat");
  assert.equal(html.getAttribute("data-chat-focus"), "");
  clearFocusUnlessChat("dashboard");
  assert.equal(html.getAttribute("data-chat-focus"), null);
});

// ── default alias and recent conversations on the new-chat screen ─────────────
const sonnet = { model_ref: "claude/sonnet", provider: "Claude", label: "Sonnet", places: { local: { connection: "c" }, other: { connection: "c" } } };
const aliasCatalog = (extra = {}) => ({
  aliases: [
    { name: "calm", compose: { model: "claude/sonnet", place: "local", cwd: "/work/calm" }, approval_preset: "read-only" },
    { name: "wild", compose: { model: "claude/sonnet", place: "other", cwd: "/work/wild" }, approval_preset: "full" },
  ],
  combos: [], toolsets: [], models: [sonnet],
  places: [{ name: "local", cwd: "/work/local", roots: ["/work"] }, { name: "other", cwd: "/work/other", roots: ["/work"] }],
  presets: ["read-only", "ask-all", "full"].map((id) => ({ id })), default_preset: "full", allow_full: true,
  ...extra,
});
const chip = (name) => main.all("button").find((b) => b.getAttribute("data-selection") === name);
const sendButton = () => button(main, "chat-send-btn");
const reasonText = () => {
  const tab = main.all("p").find((p) => p.className.includes("chat-composer-tab"));
  return tab && !tab.hidden ? tab.textContent : "";
};
const fullConversation = { title: "Earlier", turns: [], settings: { model: "claude/sonnet", place: "other", cwd: "/elsewhere", approval: "full" } };

function richTest(name, run) {
  nodeTest(name, async () => {
    reset("1");
    resetSidebar();
    resetDrafts();
    api.componentsCatalog = async () => aliasCatalog();
    api.tags = async () => ({ tags: {} });
    api.projects = async () => ({ projects: [] });
    api.recentFolders = async () => ({ folders: [] });
    api.putSessionSettings = async () => ({});
    api.sessionDetail = async () => fullConversation;
    await run();
  });
}

async function startNewFromEarlier({ expectFull = true } = {}) {
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  if (expectFull) assert.match(chip("approval").getAttribute("aria-label"), /Full/, "the earlier conversation runs with Full");
  await main.all("button").find((b) => b.getAttribute("aria-label") === "New chat").fire("click");
  await flush();
  return cleanup;
}

richTest("new chat starts from the default alias", async () => {
  saveDefaultAlias("calm");
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  assert.match(main.all("span").find((s) => s.className.includes("chat-alias-name")).textContent, /^calm$/);
  assert.equal(chip("folder").getAttribute("aria-label"), "Folder: /work/calm · local");
  assert.equal(chip("approval").getAttribute("aria-label"), "Approval: Read only");
  assert.equal(reasonText(), "");
  cleanup();
});

richTest("a project still wins over the default alias", async () => {
  saveDefaultAlias("calm");
  api.projects = async () => ({ projects: [{ name: "work", label: "Work", place: "other", folder: "/work/proj", model: "claude/sonnet", pinned: true, position: 0 }] });
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  await main.all("button").find((b) => b.getAttribute("aria-label") === "New chat in Work").fire("click");
  await flush();
  assert.equal(main.all("span").find((s) => s.className.includes("chat-alias-name")).textContent, "");
  assert.equal(chip("folder").getAttribute("aria-label"), "Folder: /work/proj · other");
  cleanup();
});

richTest("full approval is not carried into a new chat with a default alias", async () => {
  saveDefaultAlias("calm");
  const cleanup = await startNewFromEarlier();
  assert.equal(chip("approval").getAttribute("aria-label"), "Approval: Read only");
  assert.equal(chip("folder").getAttribute("aria-label"), "Folder: /work/calm · local");
  cleanup();
});

richTest("missing default alias blocks send without widening permissions", async () => {
  saveDefaultAlias("gone");
  const cleanup = await startNewFromEarlier();
  const message = 'Default alias "gone" is not available. Choose a model or update Preferences.';
  assert.equal(reasonText(), message);
  const textarea = main.all("textarea")[0];
  textarea.value = "hello";
  await textarea.fire("input");
  assert.equal(sendButton().disabled, true);
  assert.equal(reasonText(), message);
  assert.doesNotMatch(chip("approval").getAttribute("aria-label"), /Full/);
  assert.doesNotMatch(chip("folder").getAttribute("aria-label"), /elsewhere/);
  assert.equal(chip("folder").getAttribute("aria-label"), "Folder: /work/local · local");
  let sent = 0;
  api.chatStream = async () => { sent += 1; return controlledSse().response; };
  await textarea.fire("keydown", { key: "Enter", preventDefault() {} });
  assert.equal(sent, 0, "Enter does not send either");
  // The owner chooses again: any picker ends the block.
  await chip("model").fire("click");
  await main.all("button").find((b) => b.getAttribute("data-menu-item") != null && b.textContent.includes("Sonnet")).fire("click");
  assert.equal(reasonText(), "");
  assert.equal(sendButton().disabled, false);
  assert.doesNotMatch(chip("approval").getAttribute("aria-label"), /Full/);
  cleanup();
});

richTest("default alias without a usable approval never falls back to full", async () => {
  saveDefaultAlias("gone");
  const cleanup = await startNewFromEarlier();
  assert.equal(chip("approval").getAttribute("aria-label"), "Approval: Read only", "the default preset is full, the selection is not");
  cleanup();
  api.componentsCatalog = async () => aliasCatalog({ presets: ["ask-all", "full"].map((id) => ({ id })) });
  main.replaceChildren();
  const second = await startNewFromEarlier();
  assert.equal(chip("approval").getAttribute("aria-label"), "Approval: Ask all");
  second();
});

richTest("a missing default alias does not pick another alias", async () => {
  saveDefaultAlias("gone");
  api.componentsCatalog = async () => aliasCatalog({ models: [] });
  const cleanup = await startNewFromEarlier({ expectFull: false });
  assert.equal(main.all("span").find((s) => s.className.includes("chat-alias-name")).textContent, "", "no alias is chosen for the owner");
  assert.notEqual(chip("approval").getAttribute("aria-label"), "Approval: Full");
  assert.ok(reasonText().startsWith("Default alias"));
  cleanup();
});

async function openPreferences() {
  await main.all("button").find((b) => b.getAttribute("aria-label") === "Preferences").fire("click");
  return main.all("dialog")[0] ?? main.all("div").find((d) => d.getAttribute("role") === "dialog");
}

richTest("saving Preferences applies the default alias to an untouched new chat", async () => {
  saveDefaultAlias("gone");
  const cleanup = await startNewFromEarlier();
  assert.ok(reasonText());
  const dialog = await openPreferences();
  const select = dialog.all("select").find((node) => node.getAttribute("aria-label") === "Start new chats with");
  assert.deepEqual(select.all("option").map((option) => option.textContent), ["Last used model", "calm", "wild", "gone (not available)"]);
  select.value = "calm";
  await dialog.all("form")[0].fire("submit", { preventDefault() {} });
  await flush();
  assert.equal(loadDefaultAlias(), "calm");
  assert.equal(reasonText(), "");
  assert.equal(chip("approval").getAttribute("aria-label"), "Approval: Read only");
  assert.equal(chip("folder").getAttribute("aria-label"), "Folder: /work/calm · local");
  cleanup();
});

richTest("saving Preferences keeps a new chat the owner has already changed", async () => {
  saveDefaultAlias("calm");
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  const textarea = main.all("textarea")[0];
  textarea.value = "draft";
  await textarea.fire("input");
  const dialog = await openPreferences();
  dialog.all("select").find((node) => node.getAttribute("aria-label") === "Start new chats with").value = "wild";
  await dialog.all("form")[0].fire("submit", { preventDefault() {} });
  await flush();
  assert.equal(loadDefaultAlias(), "wild");
  assert.equal(chip("folder").getAttribute("aria-label"), "Folder: /work/calm · local", "the open chat is not rewritten");
  assert.equal(textarea.value, "draft");
  cleanup();
});

richTest("choose a default alias opens Preferences until one is saved", async () => {
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  const link = main.all("button").find((b) => b.textContent === "Choose a default alias");
  assert.ok(link);
  await link.fire("click");
  assert.ok(main.all("select").some((node) => node.getAttribute("aria-label") === "Start new chats with"));
  cleanup();
  main.replaceChildren();
  saveDefaultAlias("calm");
  const second = await renderChat(main, { config, rest: [] });
  await flush();
  assert.equal(main.all("button").some((b) => b.textContent === "Choose a default alias"), false);
  second();
});

richTest("new → conversation keeps the textarea", async () => {
  saveDefaultAlias("calm");
  const stream = controlledSse();
  api.chatStream = async () => stream.response;
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  const stage = main.all("section").find((s) => s.className.includes("chat-stage"));
  assert.equal(stage.getAttribute("data-new"), "");
  const textarea = main.all("textarea")[0];
  textarea.value = "Start";
  await textarea.fire("input");
  await main.all("form").at(-1).fire("submit", { preventDefault() {} });
  await flush();
  assert.equal(stage.getAttribute("data-new"), null);
  assert.equal(main.all("textarea")[0], textarea);
  stream.close();
  cleanup();
});

const headerModel = () => main.all("span").find((s) => s.className.includes("chat-header-model")).textContent;
const prefsSave = async (value) => {
  const dialog = await openPreferences();
  dialog.all("select").find((node) => node.getAttribute("aria-label") === "Start new chats with").value = value;
  await dialog.all("form")[0].fire("submit", { preventDefault() {} });
  await flush();
};

richTest("saving Preferences with the alias still missing keeps Send blocked", async () => {
  saveDefaultAlias("gone");
  const cleanup = await startNewFromEarlier();
  const textarea = main.all("textarea")[0];
  textarea.value = "typed";
  await textarea.fire("input");
  await prefsSave("gone");
  assert.equal(loadDefaultAlias(), "gone");
  assert.ok(reasonText().startsWith('Default alias "gone"'));
  assert.equal(sendButton().disabled, true);
  assert.equal(textarea.value, "typed");
  await prefsSave("");
  assert.equal(reasonText(), "", "None ends the block");
  assert.equal(sendButton().disabled, false);
  cleanup();
});

richTest("the missing state names no model until the owner picks one", async () => {
  saveDefaultAlias("gone");
  const cleanup = await startNewFromEarlier();
  assert.equal(chip("model").getAttribute("aria-label"), "Model: Choose model");
  assert.equal(headerModel(), "Choose model");
  assert.ok(main.all("button").some((b) => b.textContent === "Update Preferences"));
  await chip("model").fire("click");
  await main.all("button").find((b) => b.getAttribute("data-menu-item") != null && b.textContent.includes("Sonnet")).fire("click");
  assert.equal(chip("model").getAttribute("aria-label"), "Model: Sonnet");
  assert.equal(headerModel(), "Sonnet");
  assert.equal(main.all("button").some((b) => b.textContent === "Update Preferences"), false);
  cleanup();
});

richTest("Update Preferences opens the dialog in the missing state", async () => {
  saveDefaultAlias("gone");
  const cleanup = await startNewFromEarlier();
  await main.all("button").find((b) => b.textContent === "Update Preferences").fire("click");
  assert.ok(main.all("select").some((node) => node.getAttribute("aria-label") === "Start new chats with"));
  cleanup();
});

richTest("a default alias whose own preset is Full opens with that preset and its folder", async () => {
  saveDefaultAlias("wild");
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  assert.equal(chip("approval").getAttribute("aria-label"), "Approval: Full");
  assert.equal(chip("folder").getAttribute("aria-label"), "Folder: /work/wild · other");
  assert.equal(reasonText(), "");
  cleanup();
});

richTest("the approval chip carries the warning class when it is Full, and still reads as text", async () => {
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const approval = main.all("button").find((b) => b.getAttribute("data-selection") === "approval");
  assert.equal(approval.classList.contains("chat-approval-full"), true);
  assert.equal(approval.all("span")[0].textContent, "Full");
  cleanup();
});

richTest("the approval chip has no warning class for a lighter approval", async () => {
  api.sessionDetail = async () => ({ ...fullConversation, settings: { ...fullConversation.settings, approval: "read-only" } });
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const approval = main.all("button").find((b) => b.getAttribute("data-selection") === "approval");
  assert.equal(approval.classList.contains("chat-approval-full"), false);
  assert.equal(approval.all("span")[0].textContent, "Read only");
  cleanup();
});

richTest("the focus header names an automated conversation by its label", async () => {
  globalThis.localStorage.setItem(HISTORY_RULES_KEY, JSON.stringify({ autoOwners: ["briefing-bot"] }));
  const raw = '{"edition_label":"夕刊","generated_at":"2026-12-12T12:00:00Z","items":[]}';
  api.sessions = async () => ({
    items: [{ conversation_key: KEY, title: raw, custom_title: null, owners: ["briefing-bot"], model: "m", last_seen_at: "2026-12-12T12:00:00Z" }],
    total: 1,
  });
  api.sessionDetail = async () => ({ ...fullConversation, title: raw });
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const title = () => main.all("h1").find((h) => h.className.includes("chat-title")).textContent;
  assert.match(title(), /^夕刊 · \d\d\/\d\d \d\d:\d\d$/);
  await headerRadio("console").fire("click");
  assert.equal(title(), raw, "outside the focus view the header is as before");
  await headerRadio("focus").fire("click");
  assert.match(title(), /^夕刊 · /);
  cleanup();
});

// ── polish: the sidebar's top row, one-line rows, the footer and the narrow menu ──────────────────────────
const byLabel = (label) => main.all("button").find((b) => b.getAttribute("aria-label") === label);
const rowSessions = [
  { conversation_key: KEY, title: "Reading notes", custom_title: null, owners: ["admin"], model: "daily-chat", last_seen_at: new Date(Date.now() - 3 * 3_600_000).toISOString() },
  { conversation_key: "chat:other", title: "Trip", custom_title: null, owners: ["admin"], model: "local-claude", last_seen_at: new Date(Date.now() - 2 * 86_400_000).toISOString() },
];

richTest("the sidebar top row: Console leaves focus, the gear opens Preferences", async () => {
  api.sessions = async () => ({ items: rowSessions, total: 2 });
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const sidebarSwitch = main.all("div").find((d) => d.className === "chat-view-switch");
  assert.equal(sidebarSwitch.parentElement.className, "chat-sidebar-controls", "the switch leads the sidebar's top row");
  const consoleButton = sidebarSwitch.all("button").find((b) => b.getAttribute("aria-label") === "Console view");
  assert.equal(consoleButton.getAttribute("title"), "Console view");
  assert.equal(consoleButton.getAttribute("aria-checked"), "false");
  assert.equal(sidebarSwitch.all("button").find((b) => b.getAttribute("aria-label") === "Focus view").getAttribute("aria-checked"), "true");
  assert.equal(consoleButton.all("svg")[0].getAttribute("aria-hidden"), "true");
  const gear = byLabel("Preferences");
  assert.equal(gear.getAttribute("title"), "Preferences");
  assert.equal(main.all("dialog").length, 0);
  await gear.fire("click");
  assert.equal(main.all("dialog").length, 1, "the gear opens the Preferences dialog");
  await consoleButton.fire("click");
  assert.equal(html.getAttribute("data-chat-focus"), null, "Console view leaves the focus view");
  assert.equal(viewIs("console"), true);
  cleanup();
});

richTest("switching to Focus on a phone hands the focus to the drawer toggle when the sidebar's switch is hidden", async () => {
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  const sidebarSwitch = main.all("div").find((d) => d.className === "chat-view-switch");
  await headerRadio("console").fire("click");
  assert.equal(html.getAttribute("data-chat-focus"), null);
  const toggle = byLabel("Chats");
  toggle.offsetParent = {};
  sidebarSwitch.offsetParent = null;
  await headerRadio("focus").fire("click");
  assert.equal(html.getAttribute("data-chat-focus") !== null, true);
  assert.equal(document.activeElement, toggle, "not the hidden radio inside the closed drawer");
  cleanup();
});

richTest("a session row is one line: title and short age, with the model and full time in its tooltip", async () => {
  api.sessions = async () => ({ items: rowSessions, total: 2 });
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const row = main.all("a").find((a) => a.className.includes("chat-session-item") && a.textContent.includes("Reading notes"));
  assert.equal(row.getAttribute("aria-current"), "true");
  assert.equal(row.all("span").find((s) => s.className === "chat-session-age").textContent, "3h");
  assert.match(row.getAttribute("title"), /^Reading notes · daily-chat · /);
  assert.equal(row.children.length, 1, "one line: the model and time are in the tooltip");
  cleanup();
});

richTest("in Focus a row's state is the same mark before the title as in Console", async () => {
  api.sessions = async () => ({ items: [rowSessions[0], { ...rowSessions[1], live_status: "failed" }], total: 2 });
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.notEqual(html.getAttribute("data-chat-focus"), null);
  const row = main.all("a").find((a) => a.className.includes("chat-session-item") && a.textContent.includes("Trip"));
  const head = row.all("div").find((d) => d.className === "chat-session-head");
  assert.equal(head.children[0].className, "chat-session-mark");
  assert.equal(head.children[0].getAttribute("title"), "Failed");
  assert.equal(row.all("span").filter((span) => span.className.startsWith("dot")).length, 1, "one mark, not a second dot at the end");
  assert.equal(row.all("span").find((span) => span.className === "sr-only").textContent, " (Failed)");
  cleanup();
});

richTest("the footer says Show more in both views, with the range in its tooltip", async () => {
  api.sessions = async (limit, offset) => ({ items: rowSessions.slice(offset, offset + limit), total: 90 });
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const more = () => button(main, "chat-sidebar-more");
  assert.equal(more().textContent, "Show more");
  assert.match(more().getAttribute("title"), /of 90 · 88 more/);
  await headerRadio("console").fire("click");
  assert.equal(more().textContent, "Show more", "the console row is the same");
  assert.match(more().getAttribute("title"), /of 90 · 88 more/);
  cleanup();
});

richTest("on a narrow focus view the ... menu lists Executions and Console view", async () => {
  const previous = globalThis.matchMedia;
  globalThis.matchMedia = (query) => ({ matches: query === "(max-width: 640px)", addEventListener() {} });
  try {
    const cleanup = await renderChat(main, { config, rest: [KEY] });
    await flush();
    await byLabel("Conversation actions").fire("click");
    const labels = main.all("button").filter((b) => b.getAttribute("role") === "menuitem").map((b) => b.textContent);
    assert.deepEqual(labels.slice(0, 2), ["Executions", "Console view"]);
    await main.all("button").find((b) => b.getAttribute("role") === "menuitem" && b.textContent === "Console view").fire("click");
    assert.equal(html.getAttribute("data-chat-focus"), null);
    cleanup();
  } finally {
    globalThis.matchMedia = previous;
  }
});

richTest("the empty list text does not show before the first list response", async () => {
  let release;
  api.sessions = () => new Promise((resolve) => { release = () => resolve({ items: rowSessions, total: 2 }); });
  const pending = renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(main.textContent.includes("No conversations yet."), false);
  release();
  const cleanup = await pending;
  await flush();
  assert.equal(main.textContent.includes("No conversations yet."), false);
  cleanup();
});

richTest("the ... menu follows the title in the DOM in both views, and the header carries no view switch", async () => {
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const header = main.all("header").find((h) => h.className.includes("chat-header"));
  const order = () => header.all("div").filter((d) => ["chat-header-main", "chat-header-menu"].includes(d.className)).map((d) => d.className);
  assert.deepEqual(order(), ["chat-header-main", "chat-header-menu"]);
  const menu = header.all("div").find((d) => d.className === "chat-header-menu");
  assert.ok(menu.parentElement.className.includes("chat-header-left"));
  assert.equal(header.all("div").some((d) => d.className.includes("chat-view-switch")), false, "the switch lives in the list pane");
  await headerRadio("console").fire("click");
  assert.deepEqual(order(), ["chat-header-main", "chat-header-menu"]);
  assert.ok(menu.parentElement.className.includes("chat-header-left"), "the console keeps it after the title too");
  cleanup();
});

richTest("the list pane is one set of rows in both views: sr-only Chats heading, one filter, New chat and New project rows", async () => {
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const side = main.all("aside").find((a) => a.getAttribute("id") === "chat-sidebar");
  const shape = () => ({
    heading: side.all("h2").map((h) => `${h.className}:${h.textContent}`),
    filters: side.all("button").filter((b) => b.getAttribute("aria-label") === "Filter").length,
    gears: side.all("button").filter((b) => b.getAttribute("aria-label") === "Preferences").length,
    rows: side.all("button").filter((b) => b.className.includes("chat-focus-action")).map((b) => b.textContent),
    top: side.all("div").find((d) => d.className === "chat-sidebar-top").children.map((c) => c.className),
  });
  const focusShape = shape();
  assert.deepEqual(focusShape.heading, ["sr-only:Chats"]);
  assert.equal(focusShape.filters, 1);
  assert.equal(focusShape.gears, 1);
  assert.deepEqual(focusShape.rows, ["New chat", "New project"]);
  assert.deepEqual(focusShape.top, ["chat-sidebar-controls", "chat-sidebar-end"]);
  await headerRadio("console").fire("click");
  assert.deepEqual(shape(), focusShape, "the console card has the same elements in the same order");
  cleanup();
});

richTest("on a narrow console view the ... menu lists Executions, Agents and Focus view", async () => {
  const previous = globalThis.matchMedia;
  globalThis.matchMedia = (query) => ({ matches: query === "(max-width: 640px)", addEventListener() {} });
  try {
    const cleanup = await renderChat(main, { config, rest: [KEY] });
    await flush();
    await headerRadio("console").fire("click");
    await byLabel("Conversation actions").fire("click");
    const items = () => main.all("button").filter((b) => b.getAttribute("role") === "menuitem");
    assert.deepEqual(items().map((b) => b.textContent).slice(0, 3), ["Executions", "Tasks", "Focus view"]);
    await items().find((b) => b.textContent === "Tasks").fire("click");
    assert.equal(byLabel("Background tasks").getAttribute("aria-expanded"), "true", "the menu opens the agents drawer");
    await byLabel("Conversation actions").fire("click");
    await items().find((b) => b.textContent === "Focus view").fire("click");
    assert.notEqual(html.getAttribute("data-chat-focus"), null, "one tap to the focus view");
    cleanup();
  } finally {
    globalThis.matchMedia = previous;
  }
});

richTest("a desktop chat column squeezed under 560px moves Executions and Agents into the ... menu, without the view switch", async () => {
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await headerRadio("console").fire("click");
  const stage = main.all("section").find((s) => s.className.includes("chat-stage"));
  const items = () => main.all("button").filter((b) => b.getAttribute("role") === "menuitem").map((b) => b.textContent);
  stage.clientWidth = 700;
  await byLabel("Conversation actions").fire("click");
  assert.ok(!items().includes("Tasks"), "room enough: the buttons stay in the header");
  await byLabel("Conversation actions").fire("click");
  stage.clientWidth = 520;
  await byLabel("Conversation actions").fire("click");
  assert.deepEqual(items().slice(0, 2), ["Executions", "Tasks"]);
  assert.ok(!items().includes("Focus view"), "the view switch is in the list pane on a desktop");
  cleanup();
});

const narrow = async (run) => {
  const previous = globalThis.matchMedia;
  globalThis.matchMedia = (query) => ({ matches: query === "(max-width: 640px)", addEventListener() {} });
  try { await run(); } finally { globalThis.matchMedia = previous; }
};
const menuItems = () => main.all("button").filter((b) => b.getAttribute("role") === "menuitem");

richTest("a new chat on a narrow console still reaches Executions, Agents and Focus view, without Rename, Move or Delete", () => narrow(async () => {
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  await headerRadio("console").fire("click");
  const menu = main.all("div").find((d) => d.className === "chat-header-menu");
  assert.equal(menu.getAttribute("data-bare"), "", "CSS shows it on a phone and hides it on wide screens");
  await byLabel("Conversation actions").fire("click");
  assert.deepEqual(menuItems().map((b) => b.textContent), ["Executions", "Tasks", "Focus view"]);
  cleanup();
}));

richTest("closing the agents drawer opened from the ... menu returns focus to the ... trigger", () => narrow(async () => {
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await headerRadio("console").fire("click");
  const trigger = byLabel("Conversation actions");
  await trigger.fire("click");
  await menuItems().find((b) => b.textContent === "Tasks").fire("click");
  assert.equal(byLabel("Background tasks").getAttribute("aria-expanded"), "true");
  await trigger.fire("click");
  await menuItems().find((b) => b.textContent === "Tasks").fire("click");
  assert.equal(byLabel("Background tasks").getAttribute("aria-expanded"), "false");
  assert.equal(document.activeElement, trigger, "not the hidden Agents button");
  cleanup();
}));

richTest("the header menu rebuilds an open menu and shows a cue on the closed trigger", async () => {
  const { mountHeaderMenu } = await load("pages/chat/header-menu.js");
  let label = "Agents";
  const menu = mountHeaderMenu({ onRename() {}, onDelete() {}, extraItems: () => [{ label, action() {} }] });
  main.replaceChildren(menu.node);
  const items = () => menu.node.all("button").filter((b) => b.getAttribute("role") === "menuitem");
  await menu.trigger.fire("click");
  assert.equal(items()[0].textContent, "Agents");
  label = "Agents (1 running, needs approval)";
  menu.refresh();
  assert.equal(items()[0].textContent, "Agents (1 running, needs approval)");
  assert.equal(document.activeElement, items()[0], "the focused position is kept");
  menu.setCue("agents need approval");
  assert.equal(menu.trigger.getAttribute("aria-label"), "Conversation actions (agents need approval)");
  assert.equal(menu.trigger.getAttribute("data-attention"), "");
  menu.setCue(null);
  assert.equal(menu.trigger.getAttribute("aria-label"), "Conversation actions");
  assert.equal(menu.trigger.getAttribute("data-attention"), null);
});
