// The conversation memo: when it is read (memo-sync.js), how it is drawn and edited (memo-panel.js), and the Chat page's wiring.
import assert from "node:assert/strict";
import { test as nodeTest } from "node:test";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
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
globalThis.localStorage = memoryStorage();

const consoleDir = join(process.cwd(), "assets/console");
const load = (mod) => import(pathToFileURL(join(consoleDir, "js", mod)));
const { api } = await load("core/api.js");
const { el } = await load("core/dom.js");
const { renderChat } = await load("pages/chat/index.js");
const { turnStore } = await load("pages/chat/turn-store.js");
const { createMemoSync } = await load("pages/chat/memo-sync.js");
const { mountMemoPanel } = await load("pages/chat/memo-panel.js");

const item = (id, extra = {}) => ({
  id, kind: "todo", status: "open", text: `text ${id}`, author: "user", turn_id: null, ...extra,
});
const memo = (...items) => ({ items, open: items.filter((entry) => entry.status === "open").length });
const deferred = () => {
  let resolve;
  let reject;
  const promise = new Promise((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
};
const keyEvent = (key, extra = {}) => {
  const event = { key, bubbles: true, ...extra };
  event.preventDefault = () => { event.defaultPrevented = true; };
  event.stopPropagation = () => { event.stopped = true; };
  return event;
};

// ── sync ──

function fakeStore() {
  const records = new Map();
  const listeners = new Map();
  return {
    get: (key) => records.get(key) ?? null,
    subscribe(key, listener) {
      listeners.set(key, listener);
      return () => { if (listeners.get(key) === listener) listeners.delete(key); };
    },
    emit(key, record) {
      records.set(key, record);
      listeners.get(key)?.(record);
    },
    listening: () => [...listeners.keys()],
  };
}

function syncFixture({ key = "chat:a", unsaved = null } = {}) {
  const calls = [];
  const states = [];
  const listeners = {};
  const doc = {
    hidden: false,
    addEventListener: (name, callback) => { listeners[name] = callback; },
    removeEventListener: (name) => { delete listeners[name]; },
  };
  const fixture = {
    key, unsaved, calls, states, doc,
    reply: async () => memo(item("a")),
    store: fakeStore(),
    fire: (name) => listeners[name]?.({}),
    last: () => states.at(-1),
  };
  const call = (name) => (...args) => {
    calls.push([name, ...args]);
    return fixture.reply(name, ...args);
  };
  fixture.sync = createMemoSync({
    api: {
      chatMemo: call("get"), addMemoItem: call("add"), updateMemoItem: call("update"),
      deleteMemoItem: call("delete"), clearDoneMemo: call("clear"),
    },
    store: fixture.store,
    doc,
    getKey: () => fixture.key,
    getUnsavedKey: () => fixture.unsaved,
    onState: (state) => states.push(state),
  });
  fixture.gets = () => calls.filter(([name]) => name === "get").length;
  return fixture;
}

const running = (extra = {}) => ({ status: "running", interactionId: 7, events: [], ...extra });

nodeTest("opening a conversation reads it once; a new chat sends nothing", async () => {
  const f = syncFixture({ key: null });
  f.sync.sync();
  await f.sync.refresh();
  assert.equal(f.calls.length, 0);
  assert.deepEqual([f.last().key, f.last().available, f.last().items], [null, false, []]);

  f.key = "chat:a";
  f.sync.sync();
  f.sync.sync();
  await flush();
  assert.deepEqual(f.calls, [["get", "chat:a"]]);
  assert.deepEqual([f.last().available, f.last().open], [true, 1]);
});

nodeTest("a conversation just made by the first send is read once the Host has its first turn", async () => {
  const f = syncFixture({ unsaved: "chat:a" });
  f.sync.sync();
  f.store.emit("chat:a", running({ interactionId: null }));
  f.fire("visibilitychange");
  await flush();
  assert.equal(f.calls.length, 0, "nothing is saved yet");
  assert.equal(f.last().available, false);

  f.store.emit("chat:a", running({ interactionId: 3 }));
  await flush();
  assert.equal(f.gets(), 1);
  assert.equal(f.last().available, true);
});

nodeTest("a finished memo call, the end of a turn and coming back to the screen read it again", async () => {
  const f = syncFixture();
  f.sync.sync();
  await flush();
  const record = running();
  f.store.emit("chat:a", record);
  record.events.push({ kind: "tool_call", id: "1", name: "mcp__kotoyose__update_memo", status: "in_progress" });
  f.store.emit("chat:a", record);
  await flush();
  assert.equal(f.gets(), 1, "a running call changes nothing yet");

  record.events.push({ kind: "tool_result", id: "1", is_error: false });
  f.store.emit("chat:a", record);
  await flush();
  assert.equal(f.gets(), 2);
  f.store.emit("chat:a", record);
  await flush();
  assert.equal(f.gets(), 2, "text that keeps streaming reads nothing");

  record.status = "completed";
  f.store.emit("chat:a", record);
  await flush();
  assert.equal(f.gets(), 3);

  f.doc.hidden = true;
  f.fire("visibilitychange");
  await flush();
  assert.equal(f.gets(), 3);
  f.doc.hidden = false;
  f.fire("visibilitychange");
  await flush();
  assert.equal(f.gets(), 4);

  f.sync.cleanup();
  assert.deepEqual(f.store.listening(), []);
  f.fire("visibilitychange");
  assert.equal(f.gets(), 4);
});

nodeTest("an answer that arrives after another conversation was opened is dropped", async () => {
  const f = syncFixture();
  const slow = deferred();
  f.reply = (name, key) => (key === "chat:a" ? slow.promise : Promise.resolve(memo(item("b"))));
  f.sync.sync();
  f.key = "chat:b";
  f.sync.sync();
  await flush();
  slow.resolve(memo(item("a"), item("a2")));
  await flush();
  assert.deepEqual(f.last().items.map((entry) => entry.id), ["b"]);
  assert.deepEqual(f.store.listening(), ["chat:b"]);
});

nodeTest("a read that was overtaken by a write is read again, not shown", async () => {
  const f = syncFixture();
  f.sync.sync();
  await flush();
  const slow = deferred();
  f.reply = () => slow.promise;
  void f.sync.refresh();
  f.reply = async () => memo(item("a", { status: "done" }));
  await f.sync.update("a", { status: "done" });
  slow.resolve(memo(item("a")));
  await flush();
  assert.equal(f.last().items[0].status, "done");
  assert.deepEqual(f.calls.map(([name]) => name), ["get", "get", "update", "get"]);
});

nodeTest("a conversation the Host does not have reads as unavailable; another failure keeps what is shown", async () => {
  const f = syncFixture();
  f.sync.sync();
  await flush();
  f.reply = async () => { throw Object.assign(new Error("boom"), { status: 500 }); };
  await f.sync.refresh();
  assert.deepEqual([f.last().items.length, f.last().error], [1, "boom"]);
  f.reply = async () => { throw Object.assign(new Error("gone"), { status: 404 }); };
  await f.sync.refresh();
  assert.deepEqual([f.last().available, f.last().items, f.last().error], [false, [], null]);
});

nodeTest("a write goes to the conversation on the screen and its answer is shown", async () => {
  const f = syncFixture();
  f.sync.sync();
  await flush();
  f.reply = async () => memo(item("a"), item("b"));
  await f.sync.add({ kind: "note", text: "hi" });
  await f.sync.remove("b");
  await f.sync.clearDone();
  assert.deepEqual(f.calls.slice(1), [
    ["add", "chat:a", { kind: "note", text: "hi" }], ["delete", "chat:a", "b"], ["clear", "chat:a"],
  ]);
  assert.equal(f.last().open, 2);
});

// ── panel ──

function panelFixture({ items = [], available = true, fail = null } = {}) {
  const calls = [];
  const fixture = { calls, fail };
  const act = (name) => async (...args) => {
    calls.push([name, ...args]);
    if (fixture.fail) throw new Error(fixture.fail);
  };
  const panel = mountMemoPanel({ onAdd: act("add"), onUpdate: act("update"), onRemove: act("delete"), onClearDone: act("clear") });
  const host = el("div", {}, panel.node);
  document.body.append(host);
  fixture.panel = panel;
  fixture.show = (next = items, extra = {}) => panel.update({
    key: "chat:a", available, error: null, ...memo(...next), ...extra,
  });
  fixture.show();
  return fixture;
}

const all = (f, tag) => f.panel.node.all(tag);
const byClass = (f, tag, name) => all(f, tag).filter((node) => node.className.split(" ").includes(name));
const textButtons = (f) => byClass(f, "button", "chat-memo-text");
const checks = (f) => all(f, "input").filter((node) => node.getAttribute("type") === "checkbox");
const addInput = (f) => all(f, "input").find((node) => node.getAttribute("aria-label") === "New memo item");
const editInput = (f) => all(f, "input").find((node) => node.getAttribute("aria-label") === "Item text");
const button = (f, label) => all(f, "button").find((node) => node.getAttribute("aria-label") === label || node.textContent === label);
const alerts = (f) => all(f, "p").filter((node) => node.getAttribute("role") === "alert" && !node.hidden && node.textContent);

nodeTest("open items are listed by kind, done ones sit in a closed section, and text is never markup", () => {
  const f = panelFixture({
    items: [
      item("n", { kind: "note", text: "<img src=x>", author: "agent" }),
      item("d", { kind: "decision" }),
      item("x", { status: "done" }),
    ],
  });
  assert.deepEqual(all(f, "h3").map((node) => node.textContent), ["Waiting for you", "Good to know"]);
  assert.deepEqual(textButtons(f).map((node) => node.textContent), ["text d", "<img src=x>", "text x"]);
  const marks = byClass(f, "span", "chat-memo-author");
  assert.deepEqual(marks.map((node) => node.getAttribute("title")), ["Written by the agent"]);
  const done = all(f, "details")[0];
  assert.equal(done.getAttribute("open"), null);
  assert.equal(done.all("summary")[0].textContent, "Done (1)");
  assert.ok(button(f, "Clear done"));
  assert.deepEqual(checks(f).map((node) => [node.getAttribute("aria-label"), node.checked]), [
    ["Done: text d", false], ["Done: <img src=x>", false], ["Done: text x", true],
  ]);
});

nodeTest("an empty memo says so; a conversation not saved yet cannot take items", () => {
  const empty = panelFixture();
  assert.ok(empty.panel.node.textContent.includes("Nothing in the memo yet"));
  assert.equal(addInput(empty).disabled, false);
  assert.equal(empty.panel.summary(), null);
  const unsaved = panelFixture({ available: false });
  assert.ok(unsaved.panel.node.textContent.includes("after the first message"));
  assert.equal(addInput(unsaved).disabled, true);
});

nodeTest("adding sends the kind and the text; a refusal keeps the text and says why", async () => {
  const f = panelFixture({ fail: "at most 100 items can be open" });
  const input = addInput(f);
  const select = all(f, "select")[0];
  assert.equal(select.value, "todo");
  select.value = "note";
  input.value = "  remember  ";
  await input.fire("keydown", keyEvent("Enter", { isComposing: true }));
  await input.fire("keydown", keyEvent("Enter", { keyCode: 229 }));
  assert.equal(f.calls.length, 0, "an IME confirmation adds nothing");
  await input.fire("keydown", keyEvent("Enter"));
  await flush();
  assert.deepEqual(f.calls, [["add", { kind: "note", text: "remember" }]]);
  assert.equal(input.value, "  remember  ");
  assert.equal(alerts(f)[0].textContent, "at most 100 items can be open");

  f.fail = null;
  await button(f, "Add item").fire("click");
  await flush();
  assert.equal(input.value, "");
  assert.equal(alerts(f).length, 0);
});

nodeTest("checking completes and reopens; a failure is shown by the item and the box goes back", async () => {
  const f = panelFixture({ items: [item("a"), item("b", { status: "done" })] });
  checks(f)[0].checked = true;
  await checks(f)[0].fire("change");
  checks(f)[1].checked = false;
  await checks(f)[1].fire("change");
  assert.deepEqual(f.calls, [["update", "a", { status: "done" }], ["update", "b", { status: "open" }]]);

  f.fail = "Could not reach the server.";
  checks(f)[0].checked = true;
  await checks(f)[0].fire("change");
  await flush();
  assert.equal(checks(f)[0].checked, false);
  assert.equal(alerts(f)[0].textContent, "Could not reach the server.");
});

nodeTest("pressing the text edits it: Enter saves, an IME confirmation does not, Escape cancels", async () => {
  const f = panelFixture({ items: [item("a")] });
  await textButtons(f)[0].fire("click");
  let input = editInput(f);
  assert.equal(document.activeElement, input);
  assert.equal(input.value, "text a");

  input.value = "new text";
  await input.fire("keydown", keyEvent("Enter", { isComposing: true }));
  await input.fire("keydown", keyEvent("Escape", { isComposing: true }));
  assert.equal(f.calls.length, 0);
  assert.ok(editInput(f), "Escape that only cancels a conversion keeps the editor");

  const escape = keyEvent("Escape");
  await input.fire("keydown", escape);
  assert.equal(escape.defaultPrevented, true, "the drawer behind must not close on it");
  assert.equal(editInput(f), undefined);
  assert.equal(document.activeElement, textButtons(f)[0]);
  assert.equal(f.calls.length, 0);

  await textButtons(f)[0].fire("click");
  input = editInput(f);
  input.value = "new text";
  const kind = all(f, "select").find((node) => node.getAttribute("aria-label") === "Kind");
  kind.value = "decision";
  await input.fire("keydown", keyEvent("Enter"));
  await flush();
  assert.deepEqual(f.calls, [["update", "a", { text: "new text", kind: "decision" }]]);
  assert.equal(editInput(f), undefined);
});

nodeTest("a failed save keeps the editor and the typed text; an unchanged one sends nothing", async () => {
  const f = panelFixture({ items: [item("a")], fail: "nope" });
  await textButtons(f)[0].fire("click");
  await button(f, "Save").fire("click");
  assert.equal(f.calls.length, 0);

  await textButtons(f)[0].fire("click");
  editInput(f).value = "typed";
  await button(f, "Save").fire("click");
  await flush();
  assert.equal(editInput(f).value, "typed");
  assert.equal(alerts(f)[0].textContent, "nope");
});

nodeTest("an update that arrives while editing keeps the field, its text and the focus", async () => {
  const f = panelFixture({ items: [item("a")] });
  await textButtons(f)[0].fire("click");
  const input = editInput(f);
  input.value = "half typed";
  f.show([item("z", { kind: "decision" }), item("a", { text: "changed by the agent" })]);
  assert.equal(editInput(f), input);
  assert.equal(input.value, "half typed");
  assert.equal(document.activeElement, input);

  await input.fire("compositionstart");
  f.show([item("a")]);
  assert.ok(f.panel.node.textContent.includes("text z"), "nothing is redrawn under a conversion");
  await input.fire("compositionend");
  assert.ok(!f.panel.node.textContent.includes("text z"));

  f.show([]);
  assert.equal(editInput(f), input, "an item removed elsewhere keeps its editor");
  assert.ok(f.panel.node.textContent.includes("removed"));
});

nodeTest("focus stays on the same item when items come in above it", () => {
  const f = panelFixture({ items: [item("a"), item("b")] });
  textButtons(f)[1].focus();
  f.show([item("new"), item("a"), item("b")]);
  assert.equal(document.activeElement, textButtons(f)[2]);
});

nodeTest("delete and Clear done send their requests; another conversation drops what was typed", async () => {
  const f = panelFixture({ items: [item("a"), item("b", { status: "done" })] });
  await button(f, "Delete: text a").fire("click");
  await button(f, "Clear done").fire("click");
  assert.deepEqual(f.calls, [["delete", "a"], ["clear"]]);

  await textButtons(f)[0].fire("click");
  addInput(f).value = "for a";
  f.show([item("a")], { key: "chat:b" });
  assert.equal(addInput(f).value, "");
  assert.equal(editInput(f), undefined);
  assert.deepEqual(f.panel.summary(), { parts: [{ text: "1 open", tone: "" }], count: 1 });
});

// ── page ──

const main = el("main");
document.body.append(main);
const config = {
  aliases: { "local-claude": { connection: "r-claude", place: "local", cwd: "/tmp/ws" } },
  connections: { "r-claude": { driver: "claude.agent-sdk" } },
  pools: {},
};
const test = withChatCatalog(nodeTest, api, config);

function reset() {
  globalThis.localStorage = memoryStorage();
  globalThis.sessionStorage.clear();
  turnStore._resetForTest();
  globalThis.window.addEventListener = () => {};
  globalThis.window.removeEventListener = () => {};
  globalThis.window.matchMedia = () => ({ matches: false });
  api.sessions = async () => ({ items: [], total: 0 });
  api.sessionDetail = async () => ({ title: "Chat", turns: [] });
  api.interactionEvents = async () => ({ items: [] });
  api.chatTurns = async () => ({ turns: [] });
  api.agentsSummary = async () => ({ conversations: {} });
  api.conversationAgents = async () => ({ agents: [], pending_notices: 0, chain: { count: 0, limit: 30, stopped: false }, wake_error: null, parent_turn_id: null });
}

const memoToggle = () => main.all("button").find((node) => node.className.split(" ").includes("chat-memo-toggle"));
const pane = () => main.all("aside").find((node) => node.getAttribute("id") === "chat-side-pane");

test("the header shows how many items are open, and its button opens the Memo panel and reads it again", async () => {
  reset();
  const reads = [];
  api.chatMemo = async (key) => { reads.push(key); return memo(item("a"), item("b")); };
  const cleanup = await renderChat(main, { config, rest: ["chat:memo-1"] });
  await flush();
  assert.deepEqual(reads, ["chat:memo-1"]);
  assert.equal(memoToggle().hidden, false);
  assert.equal(memoToggle().getAttribute("aria-label"), "Memo, 2 open");
  assert.equal(memoToggle().getAttribute("aria-expanded"), "false");

  await memoToggle().fire("click");
  await flush();
  assert.equal(pane().hidden, false);
  assert.equal(memoToggle().getAttribute("aria-expanded"), "true");
  assert.equal(reads.length, 2);
  const tab = pane().all("button").find((node) => node.getAttribute("role") === "tab" && node.getAttribute("data-panel") === "memo");
  assert.equal(tab.getAttribute("aria-label"), "Memo: 2 open");
  assert.ok(pane().textContent.includes("text b"));
  cleanup();
});

test("nothing open shows no header count, and a new chat asks for nothing", async () => {
  reset();
  const reads = [];
  api.chatMemo = async (key) => { reads.push(key); return memo(item("a", { status: "done" })); };
  const cleanup = await renderChat(main, { config, rest: ["chat:memo-2"] });
  await flush();
  assert.equal(memoToggle().hidden, true);
  cleanup();

  const before = reads.length;
  const next = await renderChat(main, { config, rest: [] });
  await flush();
  assert.equal(reads.length, before);
  assert.equal(memoToggle().hidden, true);
  next();
});

/** An SSE response the test feeds frame by frame; a `null` frame ends it. */
function controlledSse(headers) {
  const frames = [];
  let waiting = null;
  const read = () => {
    if (!waiting || !frames.length) return;
    const frame = frames.shift();
    waiting(frame === null ? { done: true } : { done: false, value: new TextEncoder().encode(frame) });
    waiting = null;
  };
  return {
    push(frame) {
      frames.push(frame);
      read();
    },
    response: {
      headers,
      body: {
        getReader: () => ({
          read: () => new Promise((resolve) => {
            waiting = resolve;
            read();
          }),
          cancel: async () => {},
          releaseLock() {},
        }),
      },
    },
  };
}

test("the first message of a new chat is not read before the Host has the conversation", async () => {
  reset();
  const reads = [];
  api.chatMemo = async (key) => { reads.push(key); return memo(item("a")); };
  api.chatQueue = async () => ({ items: [], held: null, idle: true });
  api.handoffPreview = async () => ({ handoff_turns_included: 0, handoff_turns_total: 0, preview_bytes: 0, handoff_truncated: false });
  const sse = controlledSse(new Map([["x-kotoyose-turn-id", "t-1"]]));
  let conversation = null;
  api.chatStream = async (_body, options) => {
    conversation = options.conversationKey;
    return sse.response;
  };
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  const textarea = main.all("textarea")[0];
  textarea.value = "First prompt";
  await textarea.fire("input");
  await main.all("form").at(-1).fire("submit", { preventDefault() {} });
  await flush();
  assert.ok(conversation, "the message was sent");
  assert.deepEqual(reads, []);

  sse.push(`id: 0\ndata: ${JSON.stringify({ object: "kotoyose.event", kind: "turn_started", turn_id: "t-1", interaction_id: 1, conversation_key: conversation })}\n\n`);
  await flush();
  assert.deepEqual(reads, [conversation]);
  assert.equal(memoToggle().hidden, false);

  sse.push("id: 1\ndata: [DONE]\n\n");
  sse.push(null);
  await flush();
  cleanup();
});
