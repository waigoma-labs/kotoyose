// Console Chat history paging: the newest 40 turns first, older pages on demand, the server's totals for the status bar.

import assert from "node:assert/strict";
import { test as nodeTest } from "node:test";
import { withChatCatalog } from "./support/chat-catalog.mjs";
import { pathToFileURL } from "node:url";
import { join } from "node:path";
import { installFakeDom, flush } from "./support/fake-dom.mjs";

installFakeDom();
globalThis.location = { hash: "#/chat", pathname: "/admin/ui", search: "", assign() {} };
globalThis.history = { replaceState() {} };
const store = new Map();
globalThis.sessionStorage = {
  getItem: (k) => (store.has(k) ? store.get(k) : null),
  setItem: (k, v) => { store.set(k, String(v)); },
  removeItem: (k) => { store.delete(k); },
  clear: () => { store.clear(); },
};

const consoleDir = process.argv[2] || join(process.cwd(), "assets/console");
const load = (mod) => import(pathToFileURL(join(consoleDir, "js", mod)));
const { api, ApiError } = await load("core/api.js");
const { el } = await load("core/dom.js");
const { renderChat } = await load("pages/chat/index.js");
const { turnStore } = await load("pages/chat/turn-store.js");
const { _resetForTest: forgetPlaces } = await load("pages/chat/scroll-memory.js");
const { HISTORY_PAGE_SIZE } = await load("pages/chat/history-paging.js");

const main = el("main");
document.body.append(main);
const config = {
  aliases: { "local-claude": { connection: "r-claude", place: "local", cwd: "/tmp/ws" } },
  connections: { "r-claude": { driver: "claude.agent-sdk" } },
  pools: {},
};
const test = withChatCatalog(nodeTest, api, config);

const TOTAL = 100;
const turnOf = (id) => ({
  id, prompt: `q${id}`, response: `a${id}`, model: "local-claude", status: "completed", in_totals: true,
  tokens_in: 10, tokens_out: 5,
  turn_summary: { v: 1, steps: 1, usage: { prompt_tokens: 10, completion_tokens: 5 }, context_breakdown: null },
});

/** A server holding turns 1..TOTAL, answering `limit` / `before` like GET /admin/sessions/{key}. */
function serveHistory({ failOlder = null } = {}) {
  const calls = [];
  const all = Array.from({ length: TOTAL }, (_, i) => turnOf(i + 1));
  calls.all = all;
  api.sessionDetail = async (key, options = {}) => {
    calls.push({ key, ...options });
    if (options.before != null && failOlder) {
      const failure = failOlder(options);
      if (failure) throw failure;
    }
    let end = all.length;
    if (options.before != null) end = all.findIndex((turn) => turn.id === options.before);
    const start = options.limit ? Math.max(0, end - options.limit) : 0;
    const turns = all.slice(start, end);
    const hasOlder = start > 0;
    return {
      title: "Long chat",
      turns,
      has_older: hasOlder,
      older_cursor: hasOlder ? turns[0].id : null,
      turn_total: all.length,
      totals: {
        turns: all.length, steps: all.length, total_tokens: 15 * all.length,
        cache_prompt_sum: 0, cache_read_sum: null, cache_write_sum: 0,
      },
      first_turn: hasOlder ? all[0] : null,
    };
  };
  return calls;
}

let observers = [];
function installObserver() {
  observers = [];
  globalThis.IntersectionObserver = class {
    constructor(callback, options) { this.callback = callback; this.options = options; this.targets = new Set(); observers.push(this); }
    observe(target) { this.targets.add(target); }
    unobserve(target) { this.targets.delete(target); }
    disconnect() { this.targets.clear(); }
  };
}
const topReached = () => Promise.all(observers.map((o) => o.callback([{ isIntersecting: true }])));

let eventCalls = [];
function reset() {
  store.clear();
  turnStore._resetForTest();
  forgetPlaces();
  eventCalls = [];
  api.sessions = async () => ({ items: [], total: 0 });
  api.interactionEvents = async (id) => { eventCalls.push(id); return { items: [] }; };
  api.chatTurns = async () => ({ turns: [] });
  api.handoffPreview = async () => ({ handoff_turns_included: 0, handoff_turns_total: 0, preview_bytes: 0, handoff_truncated: false });
}

const userTexts = () => main.all("article")
  .filter((a) => a.className.includes("chat-msg--user"))
  .map((a) => a.all("div").find((d) => d.className.includes("chat-msg-bubble"))?.textContent ?? "");
const messagesEl = () => main.all("div").find((d) => d.className.includes("chat-messages"));
const olderRow = () => main.all("div").find((d) => d.className === "chat-older-row");
const statusBar = () => main.all("div").find((d) => d.className.includes("chat-status-bar"));
const tabs = () => main.all("button").filter((b) => b.getAttribute("role") === "tab" && !b.className.includes("chat-side-tab"));
const numbers = (from, to) => Array.from({ length: to - from + 1 }, (_, i) => from + i);
const ids = (from, to) => Array.from({ length: to - from + 1 }, (_, i) => `q${from + i}`);

test("opens_with_the_newest_page_and_the_server_totals", async () => {
  reset();
  installObserver();
  const calls = serveHistory();
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();

  assert.equal(HISTORY_PAGE_SIZE, 40);
  assert.deepEqual(calls.map(({ limit, before }) => [limit, before]), [[40, undefined]]);
  assert.deepEqual(userTexts(), ids(61, 100));
  assert.deepEqual(eventCalls.sort((a, b) => a - b), numbers(61, 100), "events are read for the loaded turns only");
  // The bar counts all 100 turns from the server's totals, not the 40 on screen.
  assert.match(statusBar().textContent, /100 turns · 100 steps/);
  assert.match(statusBar().textContent, /1\.5k tokens/);
  const row = olderRow();
  assert.ok(row, "the row for older turns is shown");
  assert.ok(row.all("button").some((b) => b.textContent === "Load older turns"));
  assert.equal(messagesEl().children.indexOf(row), 0, "it sits above the first loaded turn");
  cleanup();
});

test("reaching_the_top_loads_the_next_page_and_keeps_the_scroll_position", async () => {
  reset();
  installObserver();
  const calls = serveHistory();
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();

  const box = messagesEl();
  Object.defineProperty(box, "scrollHeight", { get: () => box.children.length * 100, configurable: true });
  box.scrollTop = 250;
  const childrenBefore = box.children.length;

  await topReached();
  await flush();

  assert.deepEqual(calls.at(-1), { key: "chat:long", provider: null, runtimeSessionId: null, limit: 40, before: 61 });
  assert.deepEqual(userTexts(), ids(21, 100), "older turns join in front, in order");
  const added = box.children.length - childrenBefore;
  assert.ok(added > 0);
  assert.equal(box.scrollTop, 250 + added * 100, "what the reader looked at stays where it was");
  assert.match(statusBar().textContent, /100 turns · 100 steps/, "loaded turns are inside the totals: no double count");
  assert.equal(olderRow().all("button").length, 1);
  assert.deepEqual(eventCalls.sort((a, b) => a - b), numbers(21, 100), "the events of the turns not loaded yet are not read");

  // The remaining 20 turns arrive with the last page, and the row goes.
  await topReached();
  await flush();
  assert.deepEqual(userTexts(), ids(1, 100));
  assert.ok(!olderRow());
  assert.deepEqual(eventCalls.sort((a, b) => a - b), numbers(1, 100), "each page's events are read once, with the page");
  cleanup();
});

test("the_button_loads_too_and_a_failure_can_be_retried", async () => {
  reset();
  installObserver();
  let failing = true;
  const calls = serveHistory({ failOlder: () => (failing ? new Error("boom") : null) });
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();

  await olderRow().all("button")[0].click();
  await flush();
  assert.match(olderRow().textContent, /Could not load older turns: boom/);
  assert.deepEqual(userTexts(), ids(61, 100), "nothing changed");
  // A failed row does not retry by itself when it is seen again.
  const before = calls.length;
  await topReached();
  await flush();
  assert.equal(calls.length, before);

  failing = false;
  const retry = olderRow().all("button").find((b) => b.textContent === "Retry");
  await retry.click();
  await flush();
  assert.deepEqual(userTexts(), ids(21, 100));
  cleanup();
});

test("a_cursor_the_server_rejects_reads_the_conversation_again_from_the_newest_page", async () => {
  reset();
  installObserver();
  let reject = false;
  const calls = serveHistory({ failOlder: () => (reject ? new ApiError(400, "before is not a turn of this conversation") : null) });
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();
  await topReached();
  await flush();
  assert.deepEqual(userTexts(), ids(21, 100));

  reject = true;
  await topReached();
  await flush();
  const last = calls.at(-1);
  assert.equal(last.before, undefined, "started again without a cursor");
  assert.equal(last.limit, 40);
  assert.deepEqual(userTexts(), ids(61, 100), "the older pages are dropped and read again on demand");
  assert.ok(olderRow().all("button").some((b) => b.textContent === "Load older turns"));
  cleanup();
});

test("rewind_reads_every_older_turn_before_it_asks", async () => {
  reset();
  installObserver();
  const calls = serveHistory();
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();

  const rewind = main.all("button").filter((b) => b.className.includes("chat-rewind-action")).at(-1);
  const pending = rewind.fire("click");
  await flush();
  assert.deepEqual(calls.slice(1).map(({ limit, before }) => [limit, before]), [[200, 61]], "the rest in one request");
  assert.deepEqual(userTexts(), ids(1, 100));
  assert.deepEqual(eventCalls.sort((a, b) => a - b), numbers(61, 100), "the older turns come without their events");
  const dialog = () => document.body.all("div").find((n) => n.attributes.role === "alertdialog");
  assert.ok(dialog(), "the confirmation opens after the turns are in");
  await dialog().fire("keydown", { key: "Enter", bubbles: true, preventDefault() {}, stopPropagation() {} });
  await pending;
  await flush();
  const context = main.all("div").find((n) => n.className === "chat-rewind-context");
  assert.ok(context.textContent.includes("q1") && context.textContent.includes("q99"), "every turn before the cut is kept");
  assert.ok(main.all("div").some((n) => n.className.includes("chat-handoff-divider--rewind") && n.textContent.includes("99 turns kept")));
  cleanup();
});

test("rewind_stops_and_says_so_when_the_older_turns_cannot_be_read", async () => {
  reset();
  installObserver();
  serveHistory({ failOlder: () => new Error("offline") });
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();

  const rewind = main.all("button").filter((b) => b.className.includes("chat-rewind-action")).at(-1);
  await rewind.fire("click");
  await flush();
  // A boolean: a failed comparison of a DOM node prints the whole (cyclic) tree and runs out of memory.
  assert.ok(!document.body.all("div").some((n) => n.attributes.role === "alertdialog"), "no confirmation");
  assert.ok(main.all("p").some((p) => p.className.includes("error") && p.textContent.includes("nothing was changed")));
  assert.ok(!main.all("div").some((n) => n.className === "chat-rewind-context"));
  assert.equal(rewind.disabled, false, "the button is usable again");
  cleanup();
});

test("trajectory_reads_events_of_the_loaded_turns_only_and_numbers_them_after_the_older_ones", async () => {
  reset();
  installObserver();
  serveHistory();
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();
  assert.deepEqual([...eventCalls].sort((a, b) => a - b), numbers(61, 100));

  await tabs()[1].fire("click");
  await flush();
  assert.deepEqual([...eventCalls].sort((a, b) => a - b), numbers(61, 100), "each turn's events once");
  const panel = main.all("div").find((d) => d.getAttribute("role") === "tabpanel" && d.className.includes("chat-traj"))
    ?? main.all("div").find((d) => d.className.includes("chat-traj"));
  assert.ok(panel.all("p").some((p) => p.textContent === "Older turns are not loaded."));
  const turnLabels = panel.all("span").filter((s) => s.className === "chat-traj-turn-num").map((s) => s.textContent);
  assert.equal(turnLabels[0], "Turn 61");
  assert.equal(turnLabels.at(-1), "Turn 100");

  // Loading the older page numbers on from 21, and the note stays while turns 1-20 are still not loaded.
  await tabs()[0].fire("click");
  await topReached();
  await flush();
  await tabs()[1].fire("click");
  await flush();
  const after = panel.all("span").filter((s) => s.className === "chat-traj-turn-num").map((s) => s.textContent);
  assert.equal(after[0], "Turn 21");
  assert.ok(panel.all("p").some((p) => p.textContent === "Older turns are not loaded."));
  cleanup();
});

test("fork_reads_every_older_turn_first_and_keeps_them_all", async () => {
  reset();
  installObserver();
  const calls = serveHistory();
  const previous = { history: globalThis.history, location: globalThis.location };
  globalThis.location = { hash: "#/chat/chat%3Along?fork=1" };
  globalThis.history = { state: null, replaceState() {} };
  const cleanup = await renderChat(main, { config, rest: ["chat:long"], query: new URLSearchParams("fork=1") });
  await flush();
  assert.deepEqual(calls.slice(1).map(({ limit, before }) => [limit, before]), [[200, 61]]);
  assert.ok(main.all("div").some((n) => n.className.includes("chat-handoff-divider--rewind") && n.textContent.includes("100 turns kept")));
  cleanup();
  Object.assign(globalThis, previous);
});

/** Holds every older-page request until `release()`. */
function holdOlderPages() {
  const original = api.sessionDetail;
  let release;
  const gate = new Promise((resolve) => { release = resolve; });
  api.sessionDetail = async (key, options = {}) => {
    if (options.before != null) await gate;
    return original(key, options);
  };
  return release;
}

test("the status bar comes from the server's totals and summaries while events are still on their way", async () => {
  reset();
  installObserver();
  serveHistory();
  api.interactionEvents = () => new Promise(() => {});
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();
  assert.match(statusBar().textContent, /100 turns · 100 steps/);
  assert.match(statusBar().textContent, /1\.5k tokens/);
  cleanup();
});

test("a read of older turns that finishes after the conversation was left changes nothing", async () => {
  reset();
  installObserver();
  serveHistory();
  const release = holdOlderPages();
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();
  await topReached();
  await flush();
  await main.all("button").find((b) => b.getAttribute("aria-label") === "New chat").click();
  await flush();
  release();
  await flush();
  assert.deepEqual(userTexts(), [], "no turn of the left conversation comes back");
  assert.ok(!olderRow());
  cleanup();
});

test("the row seen twice at once reads one page", async () => {
  reset();
  installObserver();
  const calls = serveHistory();
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();
  const before = calls.length;
  await Promise.all([topReached(), topReached()]);
  await flush();
  assert.equal(calls.length, before + 1);
  assert.deepEqual(userTexts(), ids(21, 100));
  cleanup();
});

test("a turn finished elsewhere joins the loaded turns and the totals are replaced", async () => {
  reset();
  installObserver();
  const calls = serveHistory();
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();
  await topReached();
  await flush();
  assert.deepEqual(userTexts(), ids(21, 100));

  calls.all.push(turnOf(101));
  const inner = api.sessionDetail;
  api.sessionDetail = async (key, options) => {
    const detail = await inner(key, options);
    return { ...detail, totals: { ...detail.totals, turns: 101, steps: 101, total_tokens: 1515 } };
  };
  api.chatTurns = async () => ({
    turns: [{ turn_id: "t-101", conversation_key: "chat:long", interaction_id: 101, status: "completed", last_seq: 1, pending_approvals: [] }],
  });
  await turnStore.syncActiveTurns();
  await flush();

  assert.deepEqual(userTexts(), ids(21, 101), "the newest page joins the older ones that were loaded");
  assert.match(statusBar().textContent, /101 turns · 101 steps/, "totals replaced, nothing counted twice");
  assert.match(statusBar().textContent, /1\.5k tokens/);
  await topReached();
  await flush();
  assert.equal(calls.at(-1).before, 21, "the cursor to the older pages is the one kept");
  assert.deepEqual(userTexts(), ids(1, 101));
  cleanup();
});

test("rewind pressed twice, or on another turn, while the older turns load reads them once", async () => {
  reset();
  installObserver();
  const calls = serveHistory();
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();
  const release = holdOlderPages();
  const buttons = main.all("button").filter((b) => b.className.includes("chat-rewind-action"));
  const first = buttons.at(-1).fire("click");
  await flush();
  assert.ok(buttons.every((b) => b.disabled), "every rewind button waits");
  await buttons[0].fire("click");
  await buttons.at(-1).fire("click");
  release();
  await flush();
  assert.equal(calls.filter((c) => c.before != null).length, 1);
  const dialog = () => document.body.all("div").find((n) => n.attributes.role === "alertdialog");
  assert.ok(dialog());
  await dialog().fire("keydown", { key: "Escape", bubbles: true, preventDefault() {}, stopPropagation() {} });
  await first;
  await flush();
  assert.ok(buttons.every((b) => !b.disabled));
  assert.deepEqual(eventCalls.sort((a, b) => a - b), numbers(61, 100), "cancelled: the older turns are not fetched in bulk");
  cleanup();
});

test("a second Fork press during the read is ignored, and a stopped read says why", async () => {
  const { forkConversation } = await load("pages/chat/rewind.js");
  const alive = { isAlive: () => true, conversationKey: "chat:x", errorArea: el("div") };
  assert.equal(await forkConversation({ ...alive, loadingEveryTurn: true }), undefined);
  for (const [reason, text] of [
    ["the conversation changed while its older turns were loading", /conversation changed/],
    ["the history was read again from the start twice while loading", /twice/],
  ]) {
    const chat = {
      ...alive, turns: [], isStreaming: () => false, history: { hasOlder: () => true, loadAllOlder: async () => ({ ok: false, reason }) },
    };
    assert.equal(await forkConversation(chat), null);
    assert.match(chat.errorArea.textContent, text);
    assert.match(chat.errorArea.textContent, /older turns/);
  }
});

// Elements are compared with `===` inside assert.ok: a failing assert.equal on a fake element would print its whole tree.
test("the row's observer watches the viewport, and the page is scrolled by the older turns' height, when the page scrolls", async () => {
  reset();
  installObserver();
  serveHistory();
  const page = { scrollTop: 300, clientHeight: 100 };
  document.scrollingElement = page;
  try {
    const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
    await flush();
    const box = messagesEl();
    Object.defineProperty(page, "scrollHeight", { get: () => box.children.length * 100, configurable: true });
    // The list does not scroll (a phone): the viewport is the root, and the page keeps its place.
    assert.ok(observers.at(-1).options.root === null, "the viewport is the root");
    assert.equal(observers.at(-1).options.rootMargin, "240px 0px 0px 0px");
    const childrenBefore = box.children.length;
    await topReached();
    await flush();
    assert.equal(page.scrollTop, 300 + (box.children.length - childrenBefore) * 100);
    cleanup();
  } finally {
    delete document.scrollingElement;
  }
});

test("the row's observer takes the list as its root once the list scrolls", async () => {
  reset();
  installObserver();
  serveHistory();
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();
  const box = messagesEl();
  assert.ok(observers.at(-1).options.root === null, "a list that does not scroll: the viewport");
  Object.defineProperty(box, "scrollHeight", { get: () => box.children.length * 100, configurable: true });
  await topReached();
  await flush();
  assert.ok(olderRow(), "turns 1-20 are still to load");
  const watching = observers.at(-1);
  assert.ok(watching.options.root === box, "the list is the root");
  assert.ok(watching.targets.has(olderRow()), "and the row is watched again");
  cleanup();
});

/** Each article is as tall as 100 plus its text, and starts above the reader; the box starts at the top edge. */
function stubRects() {
  const proto = Object.getPrototypeOf(main);
  const had = proto.getBoundingClientRect;
  proto.getBoundingClientRect = function rect() {
    return { top: this.tag === "article" ? -500 : 0, height: 100 + this.textContent.length };
  };
  return () => {
    if (had) proto.getBoundingClientRect = had;
    else delete proto.getBoundingClientRect;
  };
}
const articlesHeight = () => main.all("article").reduce((sum, a) => sum + 100 + a.textContent.length, 0);
const toolEvents = { items: [{ seq: 0, kind: "tool_call", payload: { type: "tool_call", id: "a", name: "Read", kind: "read", title: "Read a.js" } }] };
function gateEvents() {
  let go;
  const gate = new Promise((resolve) => { go = resolve; });
  api.interactionEvents = async (id) => { eventCalls.push(id); await gate; return toolEvents; };
  return go;
}

test("bubbles that grow above the reader move the scroll to where it was plus what they grew", async () => {
  reset();
  installObserver();
  serveHistory();
  const release = gateEvents();
  const restore = stubRects();
  try {
    const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
    await flush();
    const box = messagesEl();
    Object.defineProperty(box, "scrollHeight", { get: () => 5000, configurable: true });
    box.scrollTop = 800;
    await box.fire("scroll");
    const before = articlesHeight();
    release();
    await flush();
    const grew = articlesHeight() - before;
    assert.ok(grew > 0, "the bubbles did grow");
    assert.equal(box.scrollTop, 800 + grew, "the position moved by exactly what they grew");
    cleanup();
  } finally {
    restore();
  }
});

test("the page is moved by the growth too when the page is what scrolls, and a filled-in bubble is not measured again", async () => {
  reset();
  installObserver();
  serveHistory();
  const release = gateEvents();
  const restore = stubRects();
  const page = { scrollTop: 800, clientHeight: 100, scrollHeight: 5000 };
  document.scrollingElement = page;
  try {
    const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
    await flush();
    const box = messagesEl();
    page.scrollTop = 800;
    await box.fire("scroll");
    const before = articlesHeight();
    let measured = 0;
    const proto = Object.getPrototypeOf(main);
    const rect = proto.getBoundingClientRect;
    proto.getBoundingClientRect = function counted() { measured += 1; return rect.call(this); };
    release();
    await flush();
    const grew = articlesHeight() - before;
    assert.equal(page.scrollTop, 800 + grew);
    const firstRound = measured;
    assert.ok(firstRound > 0);
    // Another notification (say, one more turn's events): the bubbles already filled in are left alone.
    await api.interactionEvents(61);
    await flush();
    await turnStore.syncActiveTurns();
    await flush();
    assert.equal(measured, firstRound, "no measuring of bubbles that are filled in");
    cleanup();
  } finally {
    restore();
    delete document.scrollingElement;
  }
});

test("turns read for Rewind come without events and each bubble reads its own when it comes near; a cancelled rewind fetches nothing in bulk", async () => {
  reset();
  installObserver();
  serveHistory();
  api.interactionEvents = async (id) => { eventCalls.push(id); return toolEvents; };
  const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
  await flush();
  const rewind = main.all("button").filter((b) => b.className.includes("chat-rewind-action")).at(-1);
  const pending = rewind.fire("click");
  await flush();
  const dialog = () => document.body.all("div").find((n) => n.attributes.role === "alertdialog");
  await dialog().fire("keydown", { key: "Escape", bubbles: true, preventDefault() {}, stopPropagation() {} });
  await pending;
  await flush();
  assert.deepEqual(eventCalls.sort((a, b) => a - b), numbers(61, 100), "nothing fetched for the 60 turns just read");

  const bubble = main.all("article").find((a) => a.className.includes("chat-msg--assistant") && a.textContent.includes("a30"));
  const watcher = observers.find((o) => o.targets.has(bubble));
  assert.ok(watcher, "each bubble without its events is watched");
  assert.equal(watcher.options.rootMargin, "600px 0px 600px 0px");
  await watcher.callback([{ isIntersecting: false, target: bubble }]);
  await flush();
  assert.ok(!eventCalls.includes(30), "out of view: nothing");
  await watcher.callback([{ isIntersecting: true, target: bubble }]);
  await flush();
  assert.deepEqual(eventCalls.filter((id) => id <= 60), [30], "near: that turn's events only");
  assert.ok(!watcher.targets.has(bubble), "and it is not watched again");
  cleanup();
});

test("the observers pick their root again when the window changes size", async () => {
  reset();
  installObserver();
  serveHistory();
  const listeners = [];
  const had = { add: globalThis.addEventListener, remove: globalThis.removeEventListener };
  globalThis.addEventListener = (name, fn) => listeners.push([name, fn]);
  globalThis.removeEventListener = () => {};
  try {
    const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
    await flush();
    const box = messagesEl();
    assert.ok(observers.at(-1).options.root === null);
    Object.defineProperty(box, "scrollHeight", { get: () => 5000, configurable: true });
    for (const [name, fn] of listeners) if (name === "resize") fn();
    const current = observers.find((o) => o.targets.has(olderRow()));
    assert.ok(current.options.root === box, "the list scrolls now: it is the root of the row's observer");
    assert.ok(observers.every((o) => o.targets.size === 0 || o.options.root === box), "no observer with targets keeps the old root");
    cleanup();
  } finally {
    globalThis.addEventListener = had.add;
    globalThis.removeEventListener = had.remove;
  }
});

// Rows of 100px each, moved by the list's own scroll.
function layRowsOut() {
  const proto = Object.getPrototypeOf(main);
  const had = proto.getBoundingClientRect;
  proto.getBoundingClientRect = function rect() {
    const box = messagesEl();
    const index = box?.children.indexOf(this) ?? -1;
    return index < 0 ? { top: 0, height: 0 } : { top: index * 100 - (box.scrollTop || 0), height: 100 };
  };
  const size = () => {
    const box = messagesEl();
    Object.defineProperty(box, "scrollHeight", { get: () => box.children.length * 100, configurable: true });
    box.clientHeight = 500;
    return box;
  };
  return { size, restore() { if (had) proto.getBoundingClientRect = had; else delete proto.getBoundingClientRect; } };
}
const topRow = () => {
  const box = messagesEl();
  return box.children[Math.floor(box.scrollTop / 100)].textContent;
};

test("a conversation opened again shows the place the reader left, even when it is in an older page", async () => {
  reset();
  installObserver();
  serveHistory();
  const layout = layRowsOut();
  try {
    const first = await renderChat(main, { config, rest: ["chat:long"] });
    await flush();
    const box = layout.size();
    await topReached();
    await flush();
    box.scrollTop = 1230;
    await box.fire("scroll");
    const left = topRow();
    first();

    const calls = serveHistory();
    const reopening = renderChat(main, { config, rest: ["chat:long"] });
    layout.size();
    const again = await reopening;
    await flush();
    // The kept page is on screen first, so the older page may be asked for before the newest one is read again.
    assert.deepEqual(calls.map(({ before }) => before ?? "newest").sort(), [61, "newest"], "the older page with that turn is read");
    assert.equal(topRow(), left);
    assert.equal(messagesEl().scrollTop % 100, 30, "to the pixel");

    // Back at the newest message: nothing to go back to next time.
    const now = messagesEl();
    now.scrollTop = now.scrollHeight - now.clientHeight;
    await now.fire("scroll");
    again();
    const last = serveHistory();
    const cleanup = await renderChat(main, { config, rest: ["chat:long"] });
    await flush();
    assert.equal(last.length, 1);
    cleanup();
  } finally {
    layout.restore();
  }
});
