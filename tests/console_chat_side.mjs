// Side chat: when it is read, asked, stopped and reattached (side-sync.js), how it is drawn (side-panel.js), and the Chat
// page's wiring.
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
const { api, ApiError } = await load("core/api.js");
const { el } = await load("core/dom.js");
const { renderChat } = await load("pages/chat/index.js");
const { turnStore } = await load("pages/chat/turn-store.js");
const { createSideSync } = await load("pages/chat/side-sync.js");
const { mountSideChatPanel } = await load("pages/chat/side-panel.js");

/** Several zero-delay retries (they use timers) and the reads after them. */
const settle = async () => {
  for (let i = 0; i < 12; i += 1) {
    await new Promise((resolve) => setTimeout(resolve, 1));
    await flush();
  }
};

const deferred = () => {
  let resolve;
  let reject;
  const promise = new Promise((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
};

/** An SSE response the test feeds frame by frame; `end()` closes it, `break()` drops the connection. */
function controlledSse(headers = { "x-kotoyose-turn-id": "t-1", "x-conversation-key": "side-1" }) {
  const frames = [];
  let waiting = null;
  let seq = 0;
  const read = () => {
    if (!waiting || !frames.length) return;
    const frame = frames.shift();
    const { resolve, reject } = waiting;
    waiting = null;
    if (frame instanceof Error) reject(frame);
    else resolve(frame === null ? { done: true } : { done: false, value: new TextEncoder().encode(frame) });
  };
  const push = (frame) => { frames.push(frame); read(); };
  const data = (value) => push(`id: ${seq++}\ndata: ${typeof value === "string" ? value : JSON.stringify(value)}\n\n`);
  return {
    push,
    data,
    text: (content) => data({ choices: [{ delta: { content } }] }),
    thinking: (text) => data({ object: "kotoyose.event", kind: "thinking_delta", text }),
    fail: (message, code = null) => { data({ error: { message, ...(code && { code }) } }); },
    done: () => { data("[DONE]"); push(null); },
    end: () => push(null),
    break: () => push(new Error("network")),
    response: {
      headers: new Map(Object.entries(headers)),
      body: {
        getReader: () => ({
          read: () => new Promise((resolve, reject) => {
            waiting = { resolve, reject };
            read();
          }),
          cancel: async () => {},
          releaseLock() {},
        }),
      },
    },
  };
}

const served = (request_id, extra = {}) => ({
  interaction_id: 1, request_id, question: `q ${request_id}`, response: `a ${request_id}`, status: "completed",
  error: null, ...extra,
});
const view = (extra = {}) => ({
  conversation_key: "chat:a", supported: true, reason: null, side_conversation_key: null, turn_id: null, turns: [], ...extra,
});

// ── controller ──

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

function fixture({ key = "chat:a", unsaved = null, shown = true } = {}) {
  const calls = [];
  const states = [];
  let ids = 0;
  const f = {
    key, unsaved, calls, states,
    pending: new Map(),
    drafts: memoryStorage(),
    store: fakeStore(),
    read: async () => view(),
    ask: async () => controlledSse().response,
    attach: async () => controlledSse().response,
    remove: async () => null,
    cancel: async () => ({ cancelled: true }),
  };
  f.api = {
    sideChat: (k) => { calls.push(["get", k]); return f.read(k); },
    askSideChat: (k, body, options) => { calls.push(["post", k, body]); return f.ask(k, body, options); },
    deleteSideChat: (k) => { calls.push(["delete", k]); return f.remove(k); },
    attachTurn: (turnId, seq) => { calls.push(["attach", turnId, seq]); return f.attach(turnId, seq); },
    cancelTurn: (turnId, origin) => { calls.push(["cancel", turnId, origin]); return f.cancel(turnId); },
  };
  f.make = () => createSideSync({
    api: f.api, store: f.store, pending: f.pending, storage: f.drafts, delays: [0, 0],
    newRequestId: () => `req-${++ids}`,
    getKey: () => f.key, getUnsavedKey: () => f.unsaved,
    onState: (state) => states.push({ ...state, turns: state.turns.map((turn) => ({ ...turn })) }),
  });
  f.sync = f.make();
  f.last = () => states.at(-1);
  f.count = (name) => calls.filter(([kind]) => kind === name).length;
  f.open = async () => {
    f.sync.sync();
    if (shown) f.sync.setShown(true);
    await settle();
  };
  return f;
}

nodeTest("nothing is read until the panel is on screen, and each showing reads it again", async () => {
  const f = fixture({ shown: false });
  f.sync.sync();
  await settle();
  assert.equal(f.calls.length, 0);
  f.sync.setShown(true);
  f.sync.setShown(true);
  await settle();
  assert.equal(f.count("get"), 1);
  assert.deepEqual([f.last().phase, f.last().supported], ["ready", true]);
  f.sync.setShown(false);
  f.sync.setShown(true);
  await settle();
  assert.equal(f.count("get"), 2);
});

nodeTest("a conversation not saved yet sends no request until its first turn starts", async () => {
  const f = fixture({ unsaved: "chat:a" });
  await f.open();
  assert.equal(f.last().phase, "unsaved");
  assert.equal(await f.sync.send("too early"), false);
  f.store.emit("chat:a", { status: "running", interactionId: null, events: [] });
  await settle();
  assert.equal(f.calls.length, 0);
  f.store.emit("chat:a", { status: "running", interactionId: 3, events: [] });
  await settle();
  assert.equal(f.count("get"), 1);
  assert.equal(f.last().phase, "ready");

  f.key = null;
  f.sync.sync();
  await settle();
  assert.equal(f.last().phase, "none");
  assert.equal(f.count("get"), 1);
});

nodeTest("a parent that is not ready is read again when its turn moves on, not on every piece of text", async () => {
  const f = fixture();
  f.read = async () => view({ supported: false, reason: { code: "side_parent_not_ready", message: "later" } });
  await f.open();
  const record = { status: "running", interactionId: 3, events: [], text: "" };
  f.store.emit("chat:a", record);
  await settle();
  const before = f.count("get");
  f.store.emit("chat:a", record);
  await settle();
  assert.equal(f.count("get"), before);
  f.read = async () => view();
  f.store.emit("chat:a", { ...record, runTarget: {} });
  await settle();
  assert.equal(f.count("get"), before + 1);
  assert.equal(f.last().supported, true);
  f.store.emit("chat:a", { ...record, status: "completed" });
  await settle();
  assert.equal(f.count("get"), before + 1, "nothing left to wait for");
});

nodeTest("a question is sent once and its answer arrives in pieces", async () => {
  const f = fixture();
  const sse = controlledSse();
  f.ask = async () => sse.response;
  await f.open();
  void f.sync.send("  why?  ");
  await settle();
  assert.deepEqual(f.calls.at(-1), ["post", "chat:a", { text: "why?", request_id: "req-1" }]);
  assert.equal(f.last().running, true);
  assert.equal(await f.sync.send("second"), false, "one question at a time");

  sse.thinking("hmm");
  sse.text("Because ");
  await settle();
  assert.equal(f.last().turns[0].response, "Because ");
  assert.equal(f.last().turns[0].status, "in_progress");
  assert.equal(f.last().sideKey, "side-1");
  sse.text("so.");
  sse.done();
  await settle();
  assert.deepEqual([f.last().running, f.last().turns[0].status, f.last().turns[0].response], [false, "completed", "Because so."]);
  assert.equal(f.count("post"), 1);
  assert.equal(f.pending.size, 0);
  assert.equal(f.last().turns[0].record.segments.items[0].type, "thinking");
});

nodeTest("Stop cancels the turn, also when pressed before the answer has a turn id", async () => {
  const f = fixture();
  const sse = controlledSse();
  const posted = deferred();
  f.ask = () => posted.promise;
  await f.open();
  void f.sync.send("why?");
  await f.sync.stop();
  assert.equal(f.count("cancel"), 0);
  assert.equal(f.last().stopping, true);
  posted.resolve(sse.response);
  await settle();
  assert.deepEqual(f.calls.at(-1), ["cancel", "t-1", { source: "side_chat" }]);
  sse.fail("turn cancelled", "cancelled");
  await settle();
  assert.deepEqual([f.last().turns[0].status, f.last().running, f.last().stopping], ["stopped", false, false]);
});

nodeTest("a Stop the server refuses says why and can be pressed again", async () => {
  const f = fixture();
  const sse = controlledSse();
  f.ask = async () => sse.response;
  f.cancel = async () => { throw new ApiError(500, "no"); };
  await f.open();
  void f.sync.send("why?");
  await settle();
  await f.sync.stop();
  await settle();
  assert.equal(f.last().stopping, false);
  assert.match(f.last().sendError, /no/);
});

nodeTest("a provider failure stays under its question and is retried with a new request id", async () => {
  const f = fixture();
  const sse = controlledSse();
  f.ask = async () => sse.response;
  await f.open();
  void f.sync.send("why?");
  await settle();
  sse.fail("overloaded");
  await settle();
  assert.deepEqual([f.last().turns[0].status, f.last().turns[0].error, f.last().running], ["failed", "overloaded", false]);
  const next = controlledSse();
  f.ask = async () => next.response;
  void f.sync.retry(f.last().turns[0].id);
  await settle();
  assert.deepEqual(f.calls.filter(([kind]) => kind === "post").map(([, , body]) => body.request_id), ["req-1", "req-2"]);
});

nodeTest("a send whose answer is lost is asked again with the same request id", async () => {
  const f = fixture();
  const sse = controlledSse();
  let tries = 0;
  f.ask = async () => {
    tries += 1;
    if (tries === 1) throw new ApiError(0, "Could not reach the server.");
    return sse.response;
  };
  await f.open();
  void f.sync.send("why?");
  await settle();
  sse.text("ok");
  sse.done();
  await settle();
  assert.deepEqual(f.calls.filter(([kind]) => kind === "post").map(([, , body]) => body.request_id), ["req-1", "req-1"]);
  assert.equal(f.last().turns.length, 1);
  assert.equal(f.last().turns[0].status, "completed");
});

nodeTest("a send that cannot be confirmed stays unsent; Try again reuses its id", async () => {
  const f = fixture();
  f.ask = async () => { throw new ApiError(0, "Could not reach the server."); };
  await f.open();
  void f.sync.send("why?");
  await settle();
  assert.equal(f.count("post"), 3);
  assert.deepEqual([f.last().turns[0].status, f.last().running], ["unsent", false]);

  const sse = controlledSse();
  f.ask = async () => sse.response;
  void f.sync.retry(f.last().turns[0].id);
  await settle();
  assert.equal(f.calls.at(-1)[2].request_id, "req-1");
  assert.equal(f.last().turns.length, 1);
});

nodeTest("an earlier unconfirmed question is not forgotten when another is asked", async () => {
  const f = fixture();
  f.ask = async () => { throw new ApiError(0, "Could not reach the server."); };
  await f.open();
  void f.sync.send("first");
  await settle();
  void f.sync.send("second");
  await settle();
  f.sync.setShown(false);
  f.sync.setShown(true);
  await settle();
  assert.deepEqual(f.last().turns.map((turn) => [turn.question, turn.status]), [["first", "unsent"], ["second", "unsent"]]);
});

nodeTest("a lost send the server did record is shown from the server, without sending again", async () => {
  const f = fixture();
  f.ask = async () => { throw new ApiError(409, "asked", { error: { code: "side_duplicate_request" } }); };
  await f.open();
  f.read = async () => view({ side_conversation_key: "side-1", turns: [served("req-1")] });
  void f.sync.send("why?");
  await settle();
  assert.equal(f.count("post"), 1);
  assert.deepEqual(f.last().turns.map((turn) => [turn.requestId, turn.status]), [["req-1", "completed"]]);
  assert.equal(f.last().draft, "");
  assert.equal(f.last().sendError, null);
});

nodeTest("an already asked question whose read fails is not put back to be asked twice", async () => {
  const f = fixture();
  f.ask = async () => { throw new ApiError(409, "asked", { error: { code: "side_duplicate_request" } }); };
  await f.open();
  f.read = async () => { throw new ApiError(0, "Could not reach the server."); };
  void f.sync.send("why?");
  await settle();
  assert.deepEqual([f.last().turns[0].status, f.last().draft], ["unsent", ""]);
});

nodeTest("a refused question goes back into the box with the reason", async () => {
  const f = fixture();
  f.ask = async () => {
    throw new ApiError(409, "A turn is already running in this conversation.", { error: { code: "turn_in_progress" } });
  };
  await f.open();
  await f.sync.send("why?");
  await settle();
  assert.equal(f.count("post"), 1);
  assert.deepEqual(f.last().turns, []);
  assert.equal(f.last().draft, "why?");
  assert.match(f.last().sendError, /already running/);
  assert.equal(f.pending.size, 0);
});

nodeTest("a question over the limit is not sent", async () => {
  const f = fixture();
  await f.open();
  assert.equal(await f.sync.send("a".repeat(32769)), false);
  assert.equal(f.count("post"), 0);
  assert.match(f.last().sendError, /too long/);
});

nodeTest("a turn found running is reattached from the start and drawn once", async () => {
  const f = fixture();
  const sse = controlledSse();
  f.read = async () => view({
    side_conversation_key: "side-1", turn_id: "t-9",
    turns: [served("old"), served("now", { status: "in_progress", response: null })],
  });
  f.attach = async () => sse.response;
  await f.open();
  assert.deepEqual(f.calls.filter(([kind]) => kind === "attach"), [["attach", "t-9", -1]]);
  sse.text("so far");
  await settle();
  f.sync.setShown(false);
  f.sync.setShown(true);
  await settle();
  assert.equal(f.count("attach"), 1, "the stream already followed is not opened twice");
  assert.deepEqual(f.last().turns.map((turn) => [turn.requestId, turn.response]), [["old", "a old"], ["now", "so far"]]);
  assert.equal(f.last().running, true);
});

nodeTest("another conversation drops what arrives late and keeps each one's typed question", async () => {
  const f = fixture();
  const slow = deferred();
  const sse = controlledSse();
  f.read = (key) => (key === "chat:a" ? slow.promise : Promise.resolve(view({ conversation_key: key })));
  await f.open();
  f.sync.setDraft("for a");
  f.key = "chat:b";
  f.sync.sync();
  await settle();
  assert.equal(f.last().draft, "");
  f.sync.setDraft("for b");
  slow.resolve(view({ turns: [served("a1")] }));
  await settle();
  assert.deepEqual([f.last().key, f.last().turns], ["chat:b", []]);

  f.ask = async () => sse.response;
  void f.sync.send("for b");
  await settle();
  f.key = "chat:a";
  f.read = async () => view();
  f.sync.sync();
  await settle();
  sse.text("late");
  await settle();
  assert.deepEqual([f.last().turns, f.last().running, f.last().draft], [[], false, "for a"]);
  assert.equal(f.count("cancel"), 0, "leaving does not stop the server's turn");
});

nodeTest("a dropped stream reattaches after the last frame it has", async () => {
  const f = fixture();
  const first = controlledSse();
  const second = controlledSse();
  f.ask = async () => first.response;
  f.attach = async () => second.response;
  await f.open();
  void f.sync.send("why?");
  await settle();
  first.text("one ");
  await settle();
  first.break();
  await settle();
  assert.deepEqual(f.calls.filter(([kind]) => kind === "attach"), [["attach", "t-1", 0]]);
  second.push(`id: 1\ndata: ${JSON.stringify({ choices: [{ delta: { content: "two" } }] })}\n\n`);
  second.push("id: 2\ndata: [DONE]\n\n");
  second.end();
  await settle();
  assert.equal(f.last().turns[0].response, "one two");
  assert.equal(f.last().turns[0].status, "completed");
});

nodeTest("a stream that cannot come back reads the answer once, then offers to reconnect", async () => {
  const f = fixture();
  const sse = controlledSse();
  f.ask = async () => sse.response;
  f.attach = async () => { throw new ApiError(0, "Could not reach the server."); };
  await f.open();
  f.read = async () => view({ turn_id: "t-1", turns: [served("req-1", { status: "in_progress", response: null })] });
  void f.sync.send("why?");
  await settle();
  sse.break();
  await settle();
  await settle();
  const attaches = f.count("attach");
  await settle();
  assert.equal(f.count("attach"), attaches, "no endless retrying");
  assert.deepEqual([f.last().running, f.last().turns[0].status], [false, "lost"]);

  const back = controlledSse();
  f.attach = async () => back.response;
  void f.sync.reconnect();
  await settle();
  back.text("back");
  back.done();
  await settle();
  assert.equal(f.last().turns[0].response, "back");
});

nodeTest("New side chat stops following, deletes, and starts empty", async () => {
  const f = fixture();
  const sse = controlledSse();
  f.ask = async () => sse.response;
  await f.open();
  void f.sync.send("why?");
  await settle();
  await f.sync.reset();
  await settle();
  assert.equal(f.count("delete"), 1);
  assert.deepEqual([f.last().turns, f.last().running, f.last().sideKey], [[], false, null]);
  sse.text("late");
  await settle();
  assert.deepEqual(f.last().turns, []);
});

nodeTest("a failed delete says so and reads the side chat back", async () => {
  const f = fixture();
  f.read = async () => view({ side_conversation_key: "side-1", turns: [served("a")] });
  f.remove = async () => { throw new ApiError(409, "the side chat is still running"); };
  await f.open();
  await f.sync.reset();
  await settle();
  assert.match(f.last().sendError, /still running/);
  assert.equal(f.last().turns.length, 1);
});

nodeTest("a failed read says so and can be read again; cleanup stops listening", async () => {
  const f = fixture();
  f.read = async () => { throw new ApiError(500, "boom"); };
  await f.open();
  assert.equal(f.last().loadError, "boom");
  f.read = async () => view();
  await f.sync.refresh();
  assert.deepEqual([f.last().loadError, f.last().phase], [null, "ready"]);
  f.sync.cleanup();
  assert.deepEqual(f.store.listening(), []);
});

// ── the model ──

const sel = (model, effort = null, connection = "local") => ({ model, effort, connection });
const connection = (name, auth = "subscription", disabled = null) => ({ name, auth, disabled });
const option = (model, extra = {}) => ({
  model, provider: model.split("/")[0], label: model.split("/")[1], efforts: ["low", "high"], default_effort: null,
  older: false, disabled: null, connections: [connection("local")], default_connection: "local", ...extra,
});
const models = (current = sel("claude/main", "high")) => ({
  current, main: sel("claude/main", "high"),
  options: [option("claude/main"), option("claude/other"), option("claude/blocked", { disabled: "Needs your consent." }),
    option("claude/old", { older: true }), option("openai/open", { efforts: [] })],
});
const sentSelections = (f) => f.calls.filter(([kind]) => kind === "post").map(([, , body]) => body.selection);

nodeTest("a picked model is sent with the question, kept over a reload, and dropped once it runs", async () => {
  const f = fixture();
  f.read = async () => view({ model: models() });
  await f.open();
  f.sync.choose(sel("claude/other", "high"));
  assert.deepEqual(f.last().choice, sel("claude/other", "high"));

  f.sync.cleanup();
  f.sync = f.make();
  await f.open();
  assert.deepEqual(f.last().choice, sel("claude/other", "high"), "a reload keeps what was picked");

  const sse = controlledSse();
  f.ask = async () => sse.response;
  void f.sync.send("why?");
  await settle();
  assert.deepEqual(sentSelections(f), [sel("claude/other", "high")]);
  assert.deepEqual([f.last().choice, f.last().model.current], [null, sel("claude/other", "high")]);
  sse.text("so");
  sse.done();
  await settle();
  void f.sync.send("and?");
  await settle();
  assert.equal(sentSelections(f)[1], undefined, "the Host keeps the model from here");
});

nodeTest("a model picked while an answer runs is for the next question", async () => {
  const f = fixture();
  f.read = async () => view({ model: models() });
  const first = controlledSse();
  const posted = deferred();
  f.ask = () => posted.promise;
  await f.open();
  void f.sync.send("why?");
  await settle();
  f.sync.choose(sel("openai/open"));
  posted.resolve(first.response);
  await settle();
  assert.deepEqual(sentSelections(f), [undefined]);
  assert.deepEqual(f.last().choice, sel("openai/open"));
  first.done();
  await settle();
  const second = controlledSse();
  f.ask = async () => second.response;
  void f.sync.send("and?");
  await settle();
  assert.deepEqual(sentSelections(f)[1], sel("openai/open"));
});

nodeTest("an unconfirmed question is sent again with the same model; a refused one keeps the choice", async () => {
  const f = fixture();
  f.read = async () => view({ model: models() });
  f.ask = async () => { throw new ApiError(0, "Could not reach the server."); };
  await f.open();
  f.sync.choose(sel("claude/other", "low"));
  void f.sync.send("why?");
  await settle();
  f.sync.choose(sel("openai/open"));
  const sse = controlledSse();
  f.ask = async () => sse.response;
  void f.sync.retry(f.last().turns[0].id);
  await settle();
  assert.deepEqual(sentSelections(f).at(-1), sel("claude/other", "low"), "the same request, the same body");
  assert.deepEqual(f.last().choice, sel("openai/open"));
  sse.done();
  await settle();

  f.ask = async () => { throw new ApiError(403, "needs consent", { error: { code: "side_consent_required" } }); };
  void f.sync.send("again");
  await settle();
  assert.deepEqual([f.last().draft, f.last().choice], ["again", sel("openai/open")]);
});

nodeTest("New side chat goes back to the main conversation's model; a choice no longer offered is dropped", async () => {
  const f = fixture();
  f.read = async () => view({ model: models(sel("claude/other", "low")), side_conversation_key: "side-1" });
  await f.open();
  f.sync.choose(sel("openai/open"));
  f.read = async () => view({ model: models() });
  await f.sync.reset();
  await settle();
  assert.deepEqual([f.last().choice, f.last().model.current], [null, sel("claude/main", "high")]);

  f.sync.choose(sel("claude/gone"));
  await f.sync.refresh();
  assert.equal(f.last().choice, null);
});

// ── panel ──

const turn = (id, extra = {}) => ({
  id, requestId: id, question: `q ${id}`, response: `a **${id}**`, status: "completed", error: null, record: null, ...extra,
});

function panelFixture(extra = {}) {
  const calls = [];
  const act = (name) => (...args) => { calls.push([name, ...args]); };
  const panel = mountSideChatPanel({
    onSend: act("send"), onStop: act("stop"), onRetry: act("retry"), onReconnect: act("reconnect"),
    onReload: act("reload"), onNew: act("new"), onDraft: act("draft"), onChoose: act("choose"), onWeb: act("web"), onAdd: act("add"),
    confirm: async () => { calls.push(["confirm"]); return panelState.confirmed; },
  });
  const panelState = { confirmed: true };
  const host = el("div", {}, panel.node);
  document.body.append(host);
  const base = {
    key: "chat:a", phase: "ready", supported: true, reason: null, sideKey: null, turns: [], running: false,
    stopping: false, resetting: false, draft: "", draftVersion: 1, sendError: null, loadError: null,
  };
  const show = (next = {}) => panel.update({ ...base, ...extra, ...next });
  show();
  const all = (tag) => panel.node.all(tag);
  return {
    panel, calls, show, all, state: panelState,
    text: () => panel.node.textContent,
    textarea: () => all("textarea")[0],
    button: (label) => all("button").find((node) => node.getAttribute("aria-label") === label || node.textContent === label),
  };
}

const enter = (extra = {}) => {
  const event = { key: "Enter", ...extra };
  event.preventDefault = () => { event.defaultPrevented = true; };
  return event;
};
const visible = (node) => {
  for (let current = node; current; current = current.parent) if (current.hidden) return false;
  return true;
};

nodeTest("an empty side chat explains itself and warns about the first question only", () => {
  const f = panelFixture();
  assert.match(f.text(), /current conversation/);
  assert.match(f.text(), /cannot read or change files/);
  assert.match(f.text(), /first question/i);
  assert.equal(visible(f.textarea()), true);
  assert.equal(f.button("New side chat") && visible(f.button("New side chat")), false);
  assert.equal(f.panel.summary(), null);

  f.show({ turns: [turn("a")], sideKey: "side-1" });
  assert.doesNotMatch(f.text(), /re-reads/);
  assert.equal(visible(f.button("New side chat")), true);
  assert.match(f.button("New side chat").getAttribute("title"), /start again/);
});

const reading = (web = true) => {
  const model = models();
  model.options[0].connections = [{ ...connection("local"), files: true, web_search: web }];
  return model;
};

nodeTest("web search is a switch shown only where the model has it", async () => {
  const f = panelFixture({ model: reading(), web: true });
  assert.match(f.text(), /can read files but not change them/);
  const web = f.button("Web search");
  assert.deepEqual([visible(web), web.getAttribute("aria-pressed")], [true, "true"]);
  await web.click();
  assert.deepEqual(f.calls.at(-1), ["web", false]);
  f.show({ model: reading(), web: false });
  assert.equal(web.getAttribute("aria-pressed"), "false");
  f.show({ model: reading(false), web: true });
  assert.equal(visible(web), false);
});

nodeTest("a question asks for web search while it is on and the model has it", async () => {
  const sent = async (model, on) => {
    const f = fixture();
    f.read = async () => view({ model });
    await f.open();
    f.sync.setWeb(on);
    void f.sync.send("why?");
    await settle();
    f.sync.cleanup();
    return f.calls.find(([kind]) => kind === "post")[2].web_search;
  };
  assert.equal(await sent(reading(), true), true);
  assert.equal(await sent(reading(), false), undefined);
  assert.equal(await sent(reading(false), true), undefined);
});

nodeTest("a conversation that cannot use it shows why and no box; earlier answers stay", () => {
  const f = panelFixture({ supported: false, reason: { code: "side_unsupported_child", message: "raw" }, turns: [turn("a")], sideKey: "s" });
  assert.match(f.text(), /run on a Child/);
  assert.equal(visible(f.textarea()), false);
  assert.ok(f.text().includes("q a"));
  assert.equal(visible(f.button("New side chat")), true);
  f.show({ phase: "unsaved", supported: false, reason: null, turns: [], sideKey: null });
  assert.match(f.text(), /after your first message/);
  assert.equal(visible(f.textarea()), false);
});

nodeTest("Enter sends unless an IME conversion or a running question holds it; Send turns into Stop", async () => {
  const f = panelFixture();
  const box = f.textarea();
  box.value = "why?";
  await box.fire("input");
  assert.deepEqual(f.calls, [["draft", "why?"]]);
  await box.fire("keydown", enter({ isComposing: true }));
  await box.fire("keydown", enter({ keyCode: 229 }));
  await box.fire("keydown", enter({ shiftKey: true }));
  assert.equal(f.calls.length, 1);
  await box.fire("keydown", enter());
  assert.deepEqual(f.calls.at(-1), ["send", "why?"]);

  f.show({ running: true, turns: [turn("a", { status: "in_progress", response: "" })] });
  assert.equal(f.button("Send question"), undefined);
  assert.equal(box.disabled, false, "the next question can be typed");
  f.calls.length = 0;
  const held = enter();
  await box.fire("keydown", held);
  assert.equal(held.defaultPrevented, true);
  assert.deepEqual(f.calls, []);
  await f.button("Stop").fire("click");
  assert.deepEqual(f.calls, [["stop"]]);
  assert.deepEqual(f.panel.summary(), { parts: [{ text: "Answering…", tone: "" }] });
});

nodeTest("the send key setting is honoured", async () => {
  globalThis.localStorage.setItem("kotoyose.chat.sendKey", "mod-enter");
  try {
    const f = panelFixture();
    f.textarea().value = "why?";
    await f.textarea().fire("keydown", enter());
    assert.deepEqual(f.calls, []);
    await f.textarea().fire("keydown", enter({ ctrlKey: true }));
    assert.deepEqual(f.calls, [["send", "why?"]]);
  } finally {
    globalThis.localStorage.clear();
  }
});

nodeTest("answers are Markdown in order, with Copy and Add to message", async () => {
  const copied = [];
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: { writeText: async (text) => { copied.push(text); } } } });
  const f = panelFixture({ turns: [turn("a"), turn("b")], sideKey: "s" });
  assert.deepEqual(f.all("strong").map((node) => node.textContent), ["a", "b"]);
  assert.ok(f.text().indexOf("q a") < f.text().indexOf("q b"));
  const named = (label) => f.all("button").filter((node) => node.getAttribute("aria-label") === label);
  const copy = named("Copy");
  assert.equal(copy.length, 2);
  assert.deepEqual([copy[1].textContent, copy[1].getAttribute("title")], ["", "Copy"], "an icon, named");
  const plain = copy[1].all("path").length + copy[1].all("rect").length;
  await copy[1].fire("click");
  await flush();
  assert.deepEqual(copied, ["a **b**"]);
  // The icon changes and the words go to a screen reader, then both come back.
  assert.equal(copy[1].getAttribute("data-done"), "ok");
  assert.notEqual(copy[1].all("path").length + copy[1].all("rect").length, plain);
  const said = f.all("span").filter((node) => node.getAttribute("role") === "status").map((node) => node.textContent);
  assert.deepEqual(said, ["", "Copied"]);
  await named("Add to message")[0].fire("click");
  assert.deepEqual(f.calls, [["add", "a **a**"]]);
  const log = f.all("div").find((node) => node.getAttribute("role") === "log");
  assert.equal(log.getAttribute("aria-live"), "off", "as the conversation does");
});

nodeTest("a failure, a stop, an unsent question and a lost stream each say so under their question", async () => {
  const f = panelFixture({
    turns: [turn("f", { status: "failed", response: "", error: "overloaded" }), turn("s", { status: "stopped", response: "half" })],
    sideKey: "s",
  });
  assert.match(f.text(), /overloaded/);
  assert.match(f.text(), /Stopped/);
  await f.button("Try again").fire("click");
  assert.deepEqual(f.calls, [["retry", "f"]]);

  f.show({ turns: [turn("u", { status: "unsent", response: "" })] });
  assert.match(f.text(), /sent/);
  await f.button("Try again").fire("click");
  assert.deepEqual(f.calls.at(-1), ["retry", "u"]);

  f.show({ turns: [turn("l", { status: "lost", response: "" })] });
  await f.button("Reconnect").fire("click");
  assert.deepEqual(f.calls.at(-1), ["reconnect"]);

  f.show({ turns: [], loadError: "boom", phase: "loading", supported: false });
  assert.match(f.text(), /boom/);
  await f.button("Retry").fire("click");
  assert.deepEqual(f.calls.at(-1), ["reload"]);
});

nodeTest("New side chat asks once when there is an answer to lose", async () => {
  const f = panelFixture({ turns: [turn("a")], sideKey: "s" });
  f.state.confirmed = false;
  await f.button("New side chat").fire("click");
  assert.deepEqual(f.calls, [["confirm"]]);
  f.state.confirmed = true;
  await f.button("New side chat").fire("click");
  await flush();
  assert.deepEqual(f.calls.slice(1), [["confirm"], ["new"]]);
  f.calls.length = 0;
  f.show({ turns: [turn("e", { status: "failed", response: "" })] });
  await f.button("New side chat").fire("click");
  await flush();
  assert.deepEqual(f.calls, [["new"]], "nothing to lose, nothing asked");
});

const isChip = (node) => node.className.includes("chat-sidechat-model-chip");
const chipOf = (f) => f.all("button").find(isChip);
const popupOf = (f) => f.all("div").find((node) => node.getAttribute("role") === "dialog");
const sidePanelOf = (f) => f.all("div").find((node) => node.className === "chat-selection-side");
const menuRowOf = (f, label) => popupOf(f)?.all("button").find((node) => node.getAttribute("data-menu-item") != null
  && node.all("span")[0]?.textContent === label);
const foldOf = (f, title) => popupOf(f).all("button").find((node) => node.getAttribute("data-group") === title);
const rightArrow = (target) => ({ key: "ArrowRight", target, preventDefault() {} });
/** Opens the settings panel of the row, as → on it does, and lists a group's choices. */
async function choicesOf(f, label, group) {
  await popupOf(f).fire("keydown", rightArrow(menuRowOf(f, label)));
  const heading = sidePanelOf(f)?.all("div").find((node) => node.className === "chat-menu-group"
    && node.children[0].textContent === group);
  return heading?.all("button") ?? [];
}
const labels = (rows) => rows.map((node) => node.all("span")[0].textContent);

nodeTest("the model chip names what runs; its popup is the composer's, with the cost of changing", async () => {
  const f = panelFixture({ model: models(), choice: null });
  const chip = chipOf(f);
  assert.equal(chip.textContent, "main High");
  assert.equal(chip.getAttribute("aria-label"), "Side chat model: main High");
  await chip.fire("click");
  assert.equal(chip.getAttribute("aria-expanded"), "true");
  assert.ok(popupOf(f).className.includes("chat-selection-popup--model"));
  assert.match(f.text(), /re-reads the context, so it uses more/);
  assert.match(f.text(), /Manage models/);
  assert.doesNotMatch(f.text(), /Saved/, "aliases are not offered here");
  assert.equal(menuRowOf(f, "main").getAttribute("aria-checked"), "true");
  assert.match(menuRowOf(f, "main").textContent, /Main conversation/);
  assert.equal(menuRowOf(f, "blocked").disabled, true);
  assert.match(menuRowOf(f, "blocked").textContent, /consent/);
  assert.equal(menuRowOf(f, "old"), undefined, "older models are folded");
  assert.equal(menuRowOf(f, "open"), undefined, "another provider starts closed");
  assert.equal(foldOf(f, "openai").getAttribute("aria-expanded"), "false");
  await menuRowOf(f, "other").fire("click");
  assert.deepEqual(f.calls, [["choose", sel("claude/other", null)]]);
  assert.equal(chip.getAttribute("aria-expanded"), "false");

  await chip.fire("click");
  // A model with no effort of its own can also run with none.
  const efforts = await choicesOf(f, "main", "Effort");
  assert.deepEqual(labels(efforts), ["Default", "Low", "High"]);
  assert.deepEqual(await choicesOf(f, "main", "Connection"), [], "one connection is no choice");
  await efforts[1].fire("click");
  assert.deepEqual(f.calls.at(-1), ["choose", sel("claude/main", "low")]);

  // Picking what the side chat already runs is no choice at all.
  await chip.fire("click");
  await menuRowOf(f, "main").fire("click");
  assert.deepEqual(f.calls.at(-1), ["choose", null]);

  const named = models();
  named.options[0].default_effort = "high";
  f.show({ model: named });
  await chip.fire("click");
  assert.deepEqual(labels(await choicesOf(f, "main", "Effort")), ["Low", "High"]);
});

nodeTest("a model with two connections offers them; one the data policy refuses cannot be picked", async () => {
  const two = models();
  two.options[0].connections = [connection("local"), connection("work", "api_key"), connection("free", "local_llm", "Needs your consent.")];
  const f = panelFixture({ model: two, choice: null });
  await chipOf(f).fire("click");
  const rows = await choicesOf(f, "main", "Connection");
  assert.deepEqual(labels(rows), ["Subscription · local", "API key · work", "free"]);
  assert.deepEqual(rows.map((node) => node.getAttribute("aria-checked")), ["true", "false", "false"]);
  assert.deepEqual([rows[2].disabled, /consent/.test(rows[2].textContent)], [true, true]);
  await rows[1].fire("click");
  assert.deepEqual(f.calls, [["choose", sel("claude/main", "high", "work")]]);
  f.show({ choice: sel("claude/main", "high", "work") });
  await chipOf(f).fire("click");
  assert.equal((await choicesOf(f, "main", "Connection"))[1].getAttribute("aria-checked"), "true");
});

nodeTest("Escape closes the side panel, then the model popup only; a picked model says it will re-read", async () => {
  const f = panelFixture({ model: models(), choice: null, turns: [turn("a")], sideKey: "s" });
  const chip = chipOf(f);
  await chip.fire("click");
  await choicesOf(f, "main", "Effort");
  const event = () => ({ key: "Escape", preventDefault() { this.defaultPrevented = true; } });
  await popupOf(f).fire("keydown", event());
  assert.deepEqual([sidePanelOf(f), Boolean(popupOf(f))], [undefined, true]);
  const second = event();
  await popupOf(f).fire("keydown", second);
  assert.equal(second.defaultPrevented, true);
  assert.equal(popupOf(f), undefined);
  assert.doesNotMatch(f.text(), /The next question re-reads/);

  f.show({ choice: sel("claude/other", "high") });
  assert.equal(chip.textContent, "other High");
  assert.match(f.text(), /The next question re-reads/);
  f.show({ choice: sel("claude/main", "low") });
  assert.doesNotMatch(f.text(), /The next question re-reads/, "another effort keeps the context");
  f.show({ choice: sel("claude/main", "high", "work") });
  assert.match(f.text(), /re-reads the context with this connection/);

  f.show({ supported: false, model: null, choice: null });
  assert.equal(visible(chipOf(f)), false);
});

nodeTest("on touch, the model popup and New side chat do not focus a text field", async () => {
  const saved = globalThis.matchMedia;
  try {
    for (const touch of [false, true]) {
      globalThis.matchMedia = () => ({ matches: touch });
      const f = panelFixture({ model: models(), choice: null });
      await chipOf(f).fire("click");
      const search = f.all("input")[0];
      assert.equal(search.getAttribute("aria-label"), "Search models");
      assert.ok(document.activeElement === (touch ? popupOf(f) : search), "as the composer's popup");
      document.activeElement = null;
      await f.button("New side chat").fire("click");
      await flush();
      assert.equal(document.activeElement, touch ? null : f.textarea());
    }
  } finally {
    globalThis.matchMedia = saved;
  }
});

nodeTest("every button of the side chat is an icon with a name", () => {
  const f = panelFixture({
    model: models(), choice: null, sideKey: "s",
    turns: [turn("a"), turn("f", { status: "failed", response: "" }), turn("l", { status: "lost", response: "" })],
  });
  const buttons = f.all("button").filter((node) => !isChip(node));
  for (const button of buttons) {
    assert.equal(button.textContent, "", button.getAttribute("aria-label"));
    assert.ok(button.getAttribute("aria-label") && button.getAttribute("title"));
  }
  const names = new Set(buttons.map((button) => button.getAttribute("aria-label")));
  for (const name of ["New side chat", "Copy", "Add to message", "Try again", "Reconnect", "Send question"]) {
    assert.ok(names.has(name), name);
  }
});

nodeTest("the draft of each conversation is put into the box, and typing is not overwritten", () => {
  const f = panelFixture({ draft: "kept" });
  assert.equal(f.textarea().value, "kept");
  f.textarea().value = "kept and more";
  f.show({ sendError: "x" });
  assert.equal(f.textarea().value, "kept and more");
  f.show({ draft: "", draftVersion: 2 });
  assert.equal(f.textarea().value, "");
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
  api.chatMemo = async () => ({ items: [], open: 0 });
  api.agentsSummary = async () => ({ conversations: {} });
  api.conversationAgents = async () => ({ agents: [], pending_notices: 0, chain: { count: 0, limit: 30, stopped: false }, wake_error: null, parent_turn_id: null });
}

const pane = () => main.all("aside").find((node) => node.getAttribute("id") === "chat-side-pane");
const openSide = async () => {
  await main.all("button").find((node) => node.getAttribute("aria-label") === "Side panel").fire("click");
  await pane().all("button")
    .find((node) => node.className.split(" ").includes("chat-side-row") && node.getAttribute("data-panel") === "side").fire("click");
  await settle();
};
const box = (label) => main.all("textarea").find((node) => node.getAttribute("aria-label") === label);

test("the Side chat tab reads only when shown, and Add to message appends without sending", async () => {
  reset();
  const reads = [];
  api.sideChat = async (key) => {
    reads.push(key);
    return view({ side_conversation_key: "side-1", turns: [served("a")] });
  };
  api.chatStream = async () => { throw new Error("must not send"); };
  const cleanup = await renderChat(main, { config, rest: ["chat:side-page"] });
  await flush();
  assert.deepEqual(reads, []);
  await openSide();
  assert.deepEqual(reads, ["chat:side-page"]);

  const message = box("Message");
  message.value = "already typed";
  await message.fire("input");
  await pane().all("button").find((node) => node.getAttribute("aria-label") === "Add to message").fire("click");
  assert.equal(message.value, "already typed\n\na a");
  cleanup();
});

test("a side turn stays out of the turn store", async () => {
  reset();
  const sse = controlledSse();
  api.sideChat = async () => view();
  api.askSideChat = async () => sse.response;
  const cleanup = await renderChat(main, { config, rest: ["chat:side-store"] });
  await flush();
  await openSide();
  box("Side question").value = "why?";
  await box("Side question").fire("keydown", enter());
  await settle();
  sse.text("because");
  await settle();
  assert.equal(turnStore.get("chat:side-store") ?? null, null);
  assert.equal(turnStore.get("side-1") ?? null, null);
  assert.equal(turnStore.statuses().size, 0);
  assert.ok(pane().textContent.includes("because"));
  sse.done();
  await settle();
  cleanup();
});
