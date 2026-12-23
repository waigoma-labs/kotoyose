// The Chat page picks up the automatic title: it starts after the first reply only, and a cleared manual title
// falls back to the automatic one instead of the raw conversation key.
import assert from "node:assert/strict";
import { test } from "node:test";
import { pathToFileURL } from "node:url";
import { join } from "node:path";
import { installFakeDom } from "./support/fake-dom.mjs";

installFakeDom();
globalThis.location = { hash: "#/chat", pathname: "/admin/ui", search: "", assign() {} };
globalThis.history = { replaceState() {} };

const consoleDir = process.argv[2] || join(process.cwd(), "assets/console");
const load = (mod) => import(pathToFileURL(join(consoleDir, "js", mod)));
const { api } = await load("core/api.js");
const { el } = await load("core/dom.js");
const { renderChat } = await load("pages/chat/index.js");
const { turnStore } = await load("pages/chat/turn-store.js");
const { FOCUS_MODE_KEY } = await load("pages/chat/focus-mode.js");
const { _resetForTest: resetSidebar } = await load("pages/chat/sidebar.js");

function memoryStorage() {
  const map = new Map();
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => { map.set(k, String(v)); },
    removeItem: (k) => { map.delete(k); },
    clear: () => { map.clear(); },
  };
}
/** Turns the focus view on (or off) for the page rendered next. */
function useFocusView(t, on) {
  globalThis.localStorage = memoryStorage();
  globalThis.sessionStorage = memoryStorage();
  if (on) globalThis.localStorage.setItem(FOCUS_MODE_KEY, "1");
  document.documentElement.removeAttribute("data-chat-focus");
  t.after(() => {
    document.documentElement.removeAttribute("data-chat-focus");
    delete globalThis.localStorage;
    delete globalThis.sessionStorage;
  });
}

const flush = () => new Promise((r) => setImmediate(r));
const main = el("main");
document.body.append(main);
const config = {
  aliases: { "local-claude": { connection: "r-claude", place: "local", cwd: "/tmp/ws" } },
  connections: { "r-claude": { driver: "claude.agent-sdk" } },
  pools: {},
};

// Hold back the timers the title poll sets (found by their caller) so a test fires them on demand.
const realSetTimeout = globalThis.setTimeout;
const realClearTimeout = globalThis.clearTimeout;
let held = [];
let heldCleared = [];
function holdPollTimers(t) {
  held = [];
  heldCleared = [];
  globalThis.setTimeout = (fn, ms, ...rest) => {
    if (new Error().stack.includes("title-poll.js")) { held.push(fn); return { heldIndex: held.length - 1 }; }
    return realSetTimeout(fn, ms, ...rest);
  };
  globalThis.clearTimeout = (id) => {
    if (id && typeof id === "object" && "heldIndex" in id) heldCleared.push(id.heldIndex);
    else realClearTimeout(id);
  };
  t.after(() => { globalThis.setTimeout = realSetTimeout; globalThis.clearTimeout = realClearTimeout; });
}

function sse(turnId, interactionId, reply, key) {
  const encoder = new TextEncoder();
  const frames = [
    `id: 0\ndata: ${JSON.stringify({ object: "kotoyose.event", kind: "turn_started", turn_id: turnId, interaction_id: interactionId, conversation_key: key })}\n\n`,
    `id: 1\ndata: ${JSON.stringify({ choices: [{ delta: { content: reply } }] })}\n\n`,
    "id: 2\ndata: [DONE]\n\n",
  ].map((frame) => encoder.encode(frame));
  return {
    headers: new Map([["x-kotoyose-turn-id", turnId]]),
    body: { getReader: () => ({ async read() { return frames.length ? { done: false, value: frames.shift() } : { done: true, value: undefined }; } }) },
  };
}

function resetMocks() {
  turnStore._resetForTest();
  api.componentsCatalog = async () => ({ aliases: [{ name: "local-claude", driver: "claude.agent-sdk" }], combos: [], models: [], toolsets: [], places: [], presets: [] });
  api.tags = async () => ({ tags: {} });
  api.recentFolders = async () => ({ folders: [] });
  api.sessions = async () => ({ items: [], total: 0 });
  api.chatTurns = async () => ({ turns: [] });
  api.cancelTurn = async () => ({ cancelled: true });
  api.putSessionSettings = async () => ({});
}

const titleText = () => main.all("h1").concat(main.all("span"), main.all("div")).find((n) => /(^| )chat-title( |$)/.test(n.className))?.textContent;

test("poll_starts_after_the_first_reply_only", async (t) => {
  resetMocks();
  holdPollTimers(t);
  let listCalls = 0;
  api.sessions = async () => { listCalls += 1; return { items: [], total: 0 }; };
  const details = [];
  api.sessionDetail = async (key) => {
    details.push(key);
    return { title: "Generated", auto_title: "Generated", auto_title_state: "done", turns: [] };
  };
  let n = 0;
  api.chatStream = async (_body, opts) => { n += 1; return sse(`t-${n}`, 100 + n, `Reply ${n}`, opts.conversationKey); };
  const cleanup = await renderChat(main, { config, rest: [] });
  try {
    await flush();
    const ta = main.all("textarea")[0];
    const submit = async (text) => {
      ta.value = text;
      await ta.fire("input");
      await main.all("form").at(-1).fire("submit", { preventDefault() {} });
      await flush();
    };
    await submit("First prompt");
    assert.ok(main.textContent.includes("Reply 1"));
    assert.equal(held.length, 1, "one poll timer after the first reply");
    const listBefore = listCalls;
    // The turn's end read the detail once by itself (host-sync.js); the poll adds one.
    const readsBefore = details.length;
    await held[0]();
    await flush();
    assert.equal(details.length, readsBefore + 1);
    assert.equal(titleText(), "Generated");
    assert.equal(listCalls, listBefore + 1, "the list is reloaded once when the title arrives");
    await submit("Second prompt");
    assert.ok(main.textContent.includes("Reply 2"));
    assert.equal(held.length, 1, "the second reply starts nothing");
  } finally {
    cleanup();
  }
});

test("opening_a_conversation_with_a_pending_title_starts_the_poll", async (t) => {
  resetMocks();
  holdPollTimers(t);
  api.sessionDetail = async () => ({
    title: "First words", custom_title: null, auto_title: null, auto_title_state: "pending",
    turns: [{ id: 1, status: "completed", prompt: "hi", response: "hello", model: "local-claude", metadata: {} }],
  });
  const cleanup = await renderChat(main, { config, rest: ["chat:pending"] });
  try {
    await flush();
    assert.equal(held.length, 1);
  } finally {
    cleanup();
  }
});

test("opening_a_finished_conversation_starts_no_poll", async (t) => {
  resetMocks();
  holdPollTimers(t);
  for (const state of ["done", "failed", "none"]) {
    api.sessionDetail = async () => ({ title: "x", auto_title_state: state, turns: [] });
    const cleanup = await renderChat(main, { config, rest: ["chat:finished"] });
    await flush();
    cleanup();
  }
  assert.equal(held.length, 0);
});

test("clearing_the_manual_title_returns_to_the_automatic_one", async () => {
  resetMocks();
  api.sessionDetail = async () => ({
    title: "Manual name", custom_title: "Manual name", auto_title: "Automatic name", auto_title_state: "done",
    turns: [{ id: 1, status: "completed", prompt: "hi", response: "hello", model: "local-claude", metadata: {} }],
  });
  const saved = [];
  api.setSessionTitle = async (key, title) => { saved.push([key, title]); return { title }; };
  const cleanup = await renderChat(main, { config, rest: ["chat:named"] });
  try {
    await flush();
    assert.equal(titleText(), "Manual name");
    const trigger = main.all("button").find((b) => b.getAttribute("aria-label") === "Conversation actions");
    await trigger.fire("click");
    await main.all("button").find((b) => b.getAttribute("role") === "menuitem" && b.textContent === "Rename").fire("click");
    const input = main.all("input").find((n) => n.getAttribute("aria-label") === "Chat title");
    input.value = "";
    await main.all("form").find((f) => f.className === "chat-rename-form").fire("submit", { preventDefault() {} });
    await flush();
    assert.deepEqual(saved, [["chat:named", null]]);
    assert.equal(titleText(), "Automatic name", "not the conversation key");
  } finally {
    cleanup();
  }
});

test("clearing_the_manual_title_without_an_automatic_one_keeps_the_key", async () => {
  resetMocks();
  api.sessionDetail = async () => ({
    title: "Manual name", custom_title: "Manual name", auto_title: null, auto_title_state: "none",
    turns: [{ id: 1, status: "completed", prompt: "hi", response: "hello", model: "local-claude", metadata: {} }],
  });
  api.setSessionTitle = async (_key, title) => ({ title });
  const cleanup = await renderChat(main, { config, rest: ["chat:named"] });
  try {
    await flush();
    const trigger = main.all("button").find((b) => b.getAttribute("aria-label") === "Conversation actions");
    await trigger.fire("click");
    await main.all("button").find((b) => b.getAttribute("role") === "menuitem" && b.textContent === "Rename").fire("click");
    main.all("input").find((n) => n.getAttribute("aria-label") === "Chat title").value = "";
    await main.all("form").find((f) => f.className === "chat-rename-form").fire("submit", { preventDefault() {} });
    await flush();
    assert.equal(titleText(), "chat:named");
  } finally {
    cleanup();
  }
});

const openMenu = async () => {
  const trigger = main.all("button").find((b) => b.getAttribute("aria-label") === "Conversation actions");
  await trigger.fire("click");
  return trigger;
};

test("a title arriving while the header menu is open leaves the menu open", async (t) => {
  resetMocks();
  holdPollTimers(t);
  let state = "pending";
  api.sessionDetail = async () => ({
    title: state === "done" ? "Generated" : "First words", auto_title: state === "done" ? "Generated" : null, auto_title_state: state,
    turns: [{ id: 1, status: "completed", prompt: "hi", response: "hello", model: "local-claude", metadata: {} }],
  });
  const cleanup = await renderChat(main, { config, rest: ["chat:menu"] });
  try {
    await flush();
    const trigger = await openMenu();
    assert.equal(trigger.getAttribute("aria-expanded"), "true");
    state = "done";
    await held[0]();
    await flush();
    assert.equal(titleText(), "Generated");
    assert.equal(trigger.getAttribute("aria-expanded"), "true", "the menu the user opened stays open");
    assert.equal(main.all("button").filter((b) => b.getAttribute("role") === "menuitem").length > 0, true);
  } finally {
    cleanup();
  }
});

test("leaving the page stops the poll and its timer", async (t) => {
  resetMocks();
  holdPollTimers(t);
  let reads = 0;
  api.sessionDetail = async () => {
    reads += 1;
    return { title: "First words", auto_title_state: "pending", turns: [] };
  };
  const cleanup = await renderChat(main, { config, rest: ["chat:leaving"] });
  await flush();
  assert.equal(held.length, 1);
  const readsBefore = reads;
  cleanup();
  assert.deepEqual(heldCleared, [0], "the waiting timer is cleared");
  await held[0]();
  await flush();
  assert.equal(reads, readsBefore, "a timer that still fires reads nothing");
  assert.equal(held.length, 1, "and sets no new one");
});

test("in the focus view a generated title shows in the header", async (t) => {
  resetMocks();
  useFocusView(t, true);
  resetSidebar();
  holdPollTimers(t);
  api.sessionDetail = async () => ({ title: "Generated", auto_title: "Generated", auto_title_state: "done", turns: [] });
  api.chatStream = async (_body, opts) => sse("t-f1", 301, "Reply", opts.conversationKey);
  const cleanup = await renderChat(main, { config, rest: [] });
  try {
    await flush();
    assert.equal(document.documentElement.getAttribute("data-chat-focus"), "");
    const ta = main.all("textarea")[0];
    ta.value = "Focus prompt";
    await ta.fire("input");
    await main.all("form").at(-1).fire("submit", { preventDefault() {} });
    await flush();
    assert.equal(titleText(), "Focus prompt", "the first words until the title arrives");
    await held[0]();
    await flush();
    assert.equal(titleText(), "Generated");
  } finally {
    cleanup();
  }
});

test("in the focus view clearing the manual title returns to the automatic one", async (t) => {
  resetMocks();
  useFocusView(t, true);
  resetSidebar();
  let manual = "Manual name";
  const row = () => ({
    conversation_key: "chat:fnamed", title: manual ?? "Automatic name", custom_title: manual, auto_title: "Automatic name",
    last_seen_at: new Date().toISOString(), owners: ["console"],
  });
  api.sessions = async () => ({ items: [row()], total: 1 });
  api.sessionDetail = async () => ({
    title: manual ?? "Automatic name", custom_title: manual, auto_title: "Automatic name", auto_title_state: "done",
    turns: [{ id: 1, status: "completed", prompt: "hi", response: "hello", model: "local-claude", metadata: {} }],
  });
  api.setSessionTitle = async (_key, title) => { manual = title; return { title }; };
  const cleanup = await renderChat(main, { config, rest: ["chat:fnamed"] });
  try {
    await flush();
    assert.equal(document.documentElement.getAttribute("data-chat-focus"), "");
    assert.equal(titleText(), "Manual name");
    await openMenu();
    await main.all("button").find((b) => b.getAttribute("role") === "menuitem" && b.textContent === "Rename").fire("click");
    main.all("input").find((n) => n.getAttribute("aria-label") === "Chat title").value = "";
    await main.all("form").find((f) => f.className === "chat-rename-form").fire("submit", { preventDefault() {} });
    await flush();
    assert.equal(titleText(), "Automatic name", "not the conversation key, not the old manual name");
  } finally {
    cleanup();
  }
});
