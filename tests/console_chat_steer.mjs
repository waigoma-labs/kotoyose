// Chat composer while a turn runs: the text goes into the running turn (steer), and the answer decides what the screen says.
// A turn the Console does not know yet, and a delegated turn (409 not_steerable), go to the queue; an image goes to the
// queue because steer carries text only; a held answer shows the hold band; a failed send keeps the text and reuses the
// request id when it is sent again. A steered message stays as a row until it reaches the model, and can be removed or
// edited while the driver can take it back; a removal that gets no answer is sent again, and the text is not lost.
import assert from "node:assert/strict";
import { test as nodeTest } from "node:test";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { withChatCatalog } from "./support/chat-catalog.mjs";
import { installFakeDom, flush } from "./support/fake-dom.mjs";

installFakeDom();
globalThis.location = { hash: "#/chat", pathname: "/admin/ui", search: "", assign() {} };
globalThis.history = { replaceState() {} };

const consoleDir = process.argv[2] || join(process.cwd(), "assets/console");
const load = (mod) => import(pathToFileURL(join(consoleDir, "js", mod)));
const { api, ApiError } = await load("core/api.js");
const { el } = await load("core/dom.js");
const { mountComposer } = await load("pages/chat/composer.js");
const { mountConversation } = await load("pages/chat/conversation.js");
const { initialSelection, requestFields } = await load("pages/chat/selection/selection-model.js");
const { TURN_EVENTS_STATE } = await load("pages/chat/session-events.js");
const { turnStore } = await load("pages/chat/turn-store.js");
const { conversationDraftKey, loadDraft, saveDraft } = await load("pages/chat/draft-store.js");

const config = {
  aliases: { "local-claude": { connection: "r-claude", place: "local", cwd: "/tmp/ws" } },
  connections: { "r-claude": { driver: "claude.agent-sdk" } },
  pools: {},
};
const test = withChatCatalog(nodeTest, api, config);

const KEY = "chat:steer";
const EMPTY = { items: [], held: null, idle: true };
const item = (id, text, extra = {}) => ({ id, text, attachments: 0, images: 0, size_bytes: text.length, settings: {}, created_at: "t", edited_at: null, ...extra });
const settle = async () => { for (let i = 0; i < 6; i += 1) await flush(); };

/** `turn` is the running turn's id as the Console knows it (null: not known yet). */
async function composer(t, { running = true, turn = "turn-1" } = {}) {
  const main = el("main");
  document.body.replaceChildren(main);
  const catalog = await api.componentsCatalog();
  const alias = catalog.aliases[0];
  alias.compose = { cwd: config.aliases[alias.name].cwd, approval: "ask-all" };
  const calls = { get: [], steer: [], post: [], withdraw: [], submits: 0, syncs: 0 };
  // `get` and `withdraw` replace the answer of the list read and of the DELETE; `live` holds the live-event listeners.
  const server = { queue: EMPTY, steer: null, reject: null, get: null, withdraw: null, live: new Set() };
  const savedApi = { ...api };
  const savedStore = { get: turnStore.get, syncActiveTurns: turnStore.syncActiveTurns, subscribe: turnStore.subscribe };
  t.after(() => {
    Object.assign(api, savedApi);
    Object.assign(turnStore, savedStore);
  });
  Object.assign(turnStore, {
    get: (key) => (key === KEY && turn ? { turnId: turn, status: "running" } : null),
    syncActiveTurns: async () => { calls.syncs += 1; },
    subscribe: (key, listener) => {
      if (key === KEY) server.live.add(listener);
      return () => server.live.delete(listener);
    },
  });
  Object.assign(api, {
    chatQueue: async (key) => { calls.get.push(key); return server.get ? server.get(key) : server.queue; },
    steerChatTurn: async (id, body) => {
      calls.steer.push({ id, body });
      if (server.steer) return server.steer(id, body);
      return { handled: "steered", confirmed: true };
    },
    withdrawSteer: async (turnId, steerId) => {
      calls.withdraw.push({ turnId, steerId });
      if (server.withdraw) return server.withdraw(turnId, steerId);
      const found = server.queue.steers.find((entry) => entry.id === steerId);
      server.queue = { ...server.queue, steers: server.queue.steers.filter((entry) => entry.id !== steerId) };
      return { withdrawn: true, text: found.text };
    },
    enqueueChatMessage: async (key, content, settings) => {
      calls.post.push({ key, content, settings });
      if (server.reject) throw server.reject;
      const added = item(calls.post.length, typeof content === "string" ? content : content[0].text);
      server.queue = { ...server.queue, items: [...server.queue.items, added] };
      return { item: added, flushed: false, queue: server.queue };
    },
    chatTurns: async () => ({ turns: [] }),
  });
  const chat = {
    main, config, catalog, turns: [], attachments: [],
    conversationKey: KEY,
    initialSelection: (settings) => initialSelection({ catalog, sessionSettings: settings }),
    requestModel: () => requestFields(chat.selection).model,
    renderSessionList() {}, isAlive: () => true, isStreaming: () => running, isStopping: () => false,
    submitMessage: async () => { calls.submits += 1; },
    stopStream: async () => {},
  };
  chat.selection = chat.initialSelection(null);
  chat.sessionEvents = {
    getTurnEventsState: () => ({ status: TURN_EVENTS_STATE.LOADED, items: [] }),
    loadTurnEvents: async () => [],
    setTurns() {},
  };
  mountComposer(chat);
  mountConversation(chat);
  t.after(() => chat.conversationCleanup?.());
  return { chat, calls, server };
}

const strip = (chat) => chat.queue.node;
const sendButton = (chat) => chat.composerForm.all("button").find((node) => node.className.includes("chat-send-btn"));
const typeText = async (chat, text) => { chat.textarea.value = text; await chat.textarea.fire("input"); };
const enter = (chat) => chat.textarea.fire("keydown", { key: "Enter", preventDefault() {} });
const steerList = (chat) => strip(chat).all("ul").find((node) => node.getAttribute("aria-label") === "Steered messages");
const steerRows = (chat) => [...steerList(chat).children];
const heading = (chat) => strip(chat).all("div").find((node) => node.className.includes("chat-queue-steered"));
const queuedLabel = (chat) => strip(chat).all("div").find((node) => node.className === "chat-queue-lead");
const rowText = (row) => row.all("span")[0].textContent;
const rowButtons = (row) => row.all("button").map((node) => node.textContent);
const rowButton = (row, label) => row.all("button").find((node) => node.textContent === label);
const steerItem = (id, text, extra = {}) => ({ id, turn_id: "turn-1", text, withdrawable: true, ...extra });
const withSteers = (...steers) => ({ items: [], held: null, idle: false, steers });
const failure = (status, code, text = code) => new ApiError(status, text, { error: { code } });
/** The Host accepts the steer as `id` and keeps it in the list until the test takes it out. */
function acceptSteers(server, extra = {}) {
  let next = 0;
  server.steer = (_turn, body) => {
    next += 1;
    const id = `s${next}`;
    server.queue = withSteers(...(server.queue.steers ?? []), steerItem(id, body.text, extra));
    return { handled: "steered", confirmed: true, steer_id: id };
  };
}
/** Moves the mocked clock on by `ms` and lets what it woke up run. */
const pass = async (t, ms) => { t.mock.timers.tick(ms); await settle(); };
const UNCONFIRMED = "Could not confirm the removal. It may still reach the agent.";
const noAnswer = () => { throw new ApiError(0, "Could not reach the server."); };
const messageLine = (chat) => strip(chat).all("div").find((node) => node.className === "chat-queue-message");
/** A composer whose list already shows the given steered messages. */
async function waiting(t, ...steers) {
  const setup = await composer(t);
  setup.server.queue = withSteers(...steers);
  await setup.chat.queue.sync();
  return setup;
}

test("a message sent while a turn runs goes into the turn, not the queue; the box is emptied and the note says so", async (t) => {
  const { chat, calls } = await composer(t);
  await typeText(chat, "  change the plan  ");
  await enter(chat);
  await settle();
  assert.equal(calls.steer.length, 1);
  assert.equal(calls.steer[0].id, "turn-1");
  assert.equal(calls.steer[0].body.text, "change the plan", "the text a normal send would carry, trimmed");
  assert.equal(typeof calls.steer[0].body.request_id, "string");
  assert.ok(calls.steer[0].body.request_id.length > 0 && calls.steer[0].body.request_id.length <= 128);
  const expected = requestFields(chat.selection, chat.catalog);
  assert.deepEqual(calls.steer[0].body.settings, { model: expected.model, selection: expected.selection ?? null, cwd: expected.cwd ?? null, approvals: true });
  assert.equal(calls.post.length, 0, "nothing went to the queue");
  assert.equal(chat.textarea.value, "");
});

test("a steer that went to the queue shows the item in the list, and a hold shows the band with Send now", async (t) => {
  const { chat, calls, server } = await composer(t);
  server.steer = (_id, body) => {
    server.queue = { items: [item(5, body.text)], held: null, idle: false };
    return { handled: "queued", queue_id: 5, flushed: false };
  };
  await typeText(chat, "after the build");
  await enter(chat);
  await settle();
  assert.equal(calls.steer.length, 1);
  assert.equal(calls.post.length, 0, "the queue is read again, not written to");
  assert.match(strip(chat).textContent, /after the build/);
  assert.doesNotMatch(strip(chat).textContent, /on hold/);
  assert.equal(chat.textarea.value, "");

  server.steer = () => {
    server.queue = { items: [item(6, "held one")], held: { reason: "steer_unconfirmed", held_at: "t" }, idle: false };
    return { handled: "queued", queue_id: 6, flushed: false, held: "steer_unconfirmed" };
  };
  await typeText(chat, "held one");
  await enter(chat);
  await settle();
  assert.match(strip(chat).textContent, /Queued messages are on hold \(a mid-turn message may not have reached the agent\)/);
  assert.match(strip(chat).textContent, /Send now/);
});

test("a queued answer that flushed right away also picks up the new turn", async (t) => {
  const { chat, calls, server } = await composer(t);
  server.steer = () => ({ handled: "queued", queue_id: 7, flushed: true });
  await typeText(chat, "next");
  await enter(chat);
  await settle();
  assert.ok(calls.syncs >= 1, "the active turns are read again");
});

test("409 idle: the screen has caught up, so the normal send runs and nothing is queued", async (t) => {
  const { chat, calls, server } = await composer(t);
  // The Host has finished the turn; the screen catches up when it re-reads the turns.
  server.steer = () => { chat.isStreaming = () => false; throw new ApiError(409, "idle", { error: { code: "idle" } }); };
  await typeText(chat, "now free");
  await enter(chat);
  await settle();
  assert.equal(calls.steer.length, 1);
  assert.equal(calls.post.length, 0);
  assert.equal(calls.submits, 1, "then the usual send");
  assert.equal(chat.textarea.value, "now free", "the normal send takes the box itself");
});

test("409 not_steerable (a delegated turn): the message goes to the queue as before", async (t) => {
  const { chat, calls, server } = await composer(t);
  server.steer = () => { throw new ApiError(409, "not steerable", { error: { code: "not_steerable" } }); };
  await typeText(chat, "tell the child");
  await enter(chat);
  await settle();
  assert.equal(calls.steer.length, 1);
  assert.equal(calls.post.length, 1);
  assert.equal(calls.post[0].content, "tell the child");
  assert.equal(chat.textarea.value, "", "queued: the box is emptied");
});

test("a turn the Console does not know yet (no id): the message is queued and nothing is steered", async (t) => {
  const { chat, calls } = await composer(t, { turn: null });
  await typeText(chat, "before the id is known");
  await enter(chat);
  await settle();
  assert.equal(calls.steer.length, 0);
  assert.equal(calls.post.length, 1);
  assert.equal(chat.textarea.value, "");
});

test("an image in the message is queued, since steer carries text only", async (t) => {
  const { chat, calls } = await composer(t);
  chat.attachments.push({ kind: "image", name: "a.png", size: 3, dataUrl: "data:image/png;base64,AA==" });
  await typeText(chat, "look at this");
  await chat.queue.submit();
  await settle();
  assert.equal(calls.steer.length, 0, "steer carries text only");
  assert.equal(calls.post.length, 1);
  assert.ok(Array.isArray(calls.post[0].content), "the image travels in the queued content");
});

test("a failed send keeps the text; sending it again reuses the request id; a new message gets a new one", async (t) => {
  const { chat, calls, server } = await composer(t);
  let failOnce = true;
  server.steer = () => {
    if (failOnce) {
      failOnce = false;
      throw new ApiError(503, "The Host is updating; try again.", { error: { code: "draining", message: "The Host is updating; try again." } });
    }
    return { handled: "steered", confirmed: true };
  };
  await typeText(chat, "retry me");
  await enter(chat);
  await settle();
  assert.match(chat.errorArea.textContent, /The Host is updating/);
  assert.equal(chat.textarea.value, "retry me", "the text stays");
  assert.equal(calls.post.length, 0, "a refusal is not queued");

  await enter(chat);
  await settle();
  assert.equal(calls.steer.length, 2);
  assert.equal(calls.steer[1].body.request_id, calls.steer[0].body.request_id, "the same send, the same id");
  assert.equal(chat.textarea.value, "");
  assert.equal(chat.errorArea.textContent, "");

  await typeText(chat, "a new message");
  await enter(chat);
  await settle();
  assert.notEqual(calls.steer[2].body.request_id, calls.steer[0].body.request_id, "a new send, a new id");
});

test("a text attachment makes the message a queued one: the file travels in the content, the turn is not steered", async (t) => {
  const { chat, calls } = await composer(t);
  chat.attachments.push({ kind: "text", name: "a.txt", size: 3, text: "abc" });
  await typeText(chat, "see file");
  await enter(chat);
  await settle();
  assert.equal(calls.steer.length, 0, "steer carries the text only, so a file means the queue");
  assert.equal(calls.post.length, 1);
  assert.match(calls.post[0].content, /<attached_file name="a.txt">\nabc\n<\/attached_file>\n\nsee file/);
  assert.deepEqual(chat.attachments, []);
});

test("404 (the turn is gone): the message goes to the queue as a refusal of steer would", async (t) => {
  const { chat, calls, server } = await composer(t);
  server.steer = () => { throw new ApiError(404, "turn not found", { error: { code: "not_found" } }); };
  await typeText(chat, "after the turn");
  await enter(chat);
  await settle();
  assert.equal(calls.steer.length, 1);
  assert.equal(calls.post.length, 1, "queued");
  assert.equal(calls.post[0].content, "after the turn");
  assert.equal(chat.textarea.value, "");
});

test("404, and then the queue says idle: the usual send runs, nothing is queued", async (t) => {
  const { chat, calls, server } = await composer(t);
  server.steer = () => { chat.isStreaming = () => false; throw new ApiError(404, "turn not found", { error: { code: "not_found" } }); };
  server.reject = new ApiError(409, "idle", { error: { code: "idle" } });
  await typeText(chat, "now that it is free");
  await enter(chat);
  await settle();
  assert.equal(calls.steer.length, 1);
  assert.equal(calls.post.length, 1, "the queue was asked and said idle");
  assert.equal(calls.submits, 1, "then the usual send");
  assert.equal(chat.textarea.value, "now that it is free");
});

test("a network failure says the delivery is not confirmed; the text stays; sending again reuses the id", async (t) => {
  const { chat, calls, server } = await composer(t);
  let down = true;
  server.steer = () => {
    if (down) { down = false; throw new ApiError(0, "Could not reach the server."); }
    return { handled: "steered", confirmed: true };
  };
  await typeText(chat, "over the wire");
  await enter(chat);
  await settle();
  assert.equal(chat.errorArea.textContent, "Delivery not confirmed; send again to retry");
  assert.equal(chat.textarea.value, "over the wire");
  assert.equal(calls.post.length, 0);
  await enter(chat);
  await settle();
  assert.equal(calls.steer[1].body.request_id, calls.steer[0].body.request_id, "the same send, the same id");
  assert.equal(chat.textarea.value, "");
});

test("413 and 422 are shown as they are; the text stays and nothing is queued", async (t) => {
  const { chat, calls, server } = await composer(t);
  server.steer = () => { throw new ApiError(413, "Message too large (1 MiB max)", { error: { code: "too_large" } }); };
  await typeText(chat, "a lot of text");
  await enter(chat);
  await settle();
  assert.match(chat.errorArea.textContent, /Message too large \(1 MiB max\)/);
  assert.equal(chat.textarea.value, "a lot of text");

  server.steer = () => { throw new ApiError(422, "text must not be empty", { error: { code: "invalid" } }); };
  await enter(chat);
  await settle();
  assert.match(chat.errorArea.textContent, /text must not be empty/);
  assert.equal(calls.post.length, 0, "a refusal is not queued");
  assert.equal(chat.textarea.value, "a lot of text");
});

test("while a steer waits, the send button is held; it is free again when the answer comes", async (t) => {
  const { chat, server } = await composer(t);
  let release;
  server.steer = () => new Promise((resolve) => { release = () => resolve({ handled: "steered", confirmed: true }); });
  await typeText(chat, "hold on");
  await enter(chat);
  await flush();
  assert.equal(sendButton(chat).disabled, true, "waiting: no second send");
  assert.equal(sendButton(chat).getAttribute("aria-busy"), "true");
  release();
  await settle();
  assert.equal(sendButton(chat).disabled, false);
  assert.equal(sendButton(chat).getAttribute("aria-busy"), null);
});

test("a send waiting for one conversation does not stop a send in another", async (t) => {
  const { chat, calls, server } = await composer(t);
  let release;
  server.steer = () => new Promise((resolve) => { release = () => resolve({ handled: "steered", confirmed: true }); });
  await typeText(chat, "first conversation");
  await enter(chat);
  await flush();
  chat.conversationKey = "chat:other";
  chat.textarea.value = "second conversation";
  await chat.queue.submit();
  await settle();
  assert.equal(calls.post.length, 1, "the other conversation was not held back");
  assert.equal(calls.post[0].key, "chat:other");
  release();
  await settle();
});

test("a steer that answers after the conversation was left does not show its row on the new one; its stored draft loses the sent part", async (t) => {
  const { chat, server } = await composer(t);
  let release;
  server.steer = () => new Promise((resolve) => { release = () => resolve({ handled: "steered", steer_id: "s1" }); });
  saveDraft(conversationDraftKey(KEY), { text: "change the plan", attachments: [] });
  await typeText(chat, "change the plan");
  await enter(chat);
  await flush();
  chat.conversationKey = "chat:left-behind";
  chat.textarea.value = "";
  chat.queue.follow();
  release();
  await settle();
  assert.equal(steerRows(chat).length, 0, "the new conversation shows nothing of it");
  assert.equal(strip(chat).hidden, true);
  assert.equal(loadDraft(conversationDraftKey(KEY)), null, "the sent text is gone from the left conversation's draft");
});


test("a steered message is a row at once, without buttons until the list is read; the read replaces it, not adds to it", async (t) => {
  const { chat, server } = await composer(t);
  acceptSteers(server);
  let release;
  server.get = () => new Promise((resolve) => { release = () => resolve(server.queue); });
  await typeText(chat, "change\n  the plan");
  await enter(chat);
  await settle();
  assert.equal(strip(chat).hidden, false);
  assert.equal(heading(chat).hidden, false);
  assert.equal(heading(chat).textContent, "Steered — applies after the current step");
  assert.deepEqual(steerRows(chat).map(rowText), ["change the plan"]);
  assert.equal(steerRows(chat)[0].className, "chat-queue-row", "the same parts as a queued row");
  assert.deepEqual(rowButtons(steerRows(chat)[0]), [], "whether it can be taken back is not known yet");
  release();
  await settle();
  assert.deepEqual(steerRows(chat).map(rowText), ["change the plan"], "one row for one id");
  assert.deepEqual(rowButtons(steerRows(chat)[0]), ["Edit", "Remove"]);
});

test("a row stays through the periodic reads and goes when the list no longer has it", async (t) => {
  const { chat, server } = await composer(t);
  acceptSteers(server);
  await typeText(chat, "tighten the test");
  await enter(chat);
  await settle();
  const row = steerRows(chat)[0];
  for (let i = 0; i < 4; i += 1) await chat.queue.sync();
  assert.equal(steerRows(chat)[0], row, "the same node, still there after many reads");
  server.queue = EMPTY;
  await chat.queue.sync();
  assert.equal(steerRows(chat).length, 0);
  assert.equal(heading(chat).hidden, true);
  assert.equal(strip(chat).hidden, true);
});

test("only steered messages: no Queued label, no hold band, no Send now; with a queued item they come back, steers first", async (t) => {
  const { chat, server } = await composer(t);
  server.queue = { ...withSteers(steerItem("s1", "mid-turn")), held: { reason: "steer_unconfirmed", held_at: "t" } };
  await chat.queue.sync();
  const hold = strip(chat).all("div").find((node) => node.className === "chat-queue-hold");
  assert.equal(strip(chat).hidden, false);
  assert.equal(queuedLabel(chat).hidden, true);
  assert.equal(hold.hidden, true, "the queue's band and its buttons stay away");
  server.queue = { ...server.queue, items: [item(1, "queued one")] };
  await chat.queue.sync();
  assert.equal(queuedLabel(chat).hidden, false);
  assert.equal(hold.hidden, false);
  const lists = strip(chat).all("ul");
  assert.equal(lists[0], steerList(chat), "the steered rows come first");
  assert.deepEqual(lists[1].children.map((row) => rowText(row)), ["queued one"]);
  assert.deepEqual(rowButtons(lists[1].children[0]), ["Edit", "Delete"]);
});

test("an old answer without steers is an empty list", async (t) => {
  const { chat, server } = await composer(t);
  server.queue = { items: [item(1, "queued one")], held: null, idle: false };
  await chat.queue.sync();
  assert.equal(steerRows(chat).length, 0);
  assert.equal(heading(chat).hidden, true);
  assert.match(strip(chat).textContent, /queued one/);
});

test("a row the driver cannot take back (codex) has no buttons", async (t) => {
  const { chat } = await waiting(t, steerItem("s1", "for codex", { withdrawable: false }));
  assert.deepEqual(steerRows(chat).map(rowText), ["for codex"]);
  assert.equal(steerRows(chat)[0].all("button").length, 0);
});

test("a list read that started before the steer was accepted does not remove its row", async (t) => {
  const { chat, server } = await composer(t);
  acceptSteers(server);
  let releaseOld;
  server.get = () => new Promise((resolve) => { releaseOld = () => resolve(EMPTY); });
  void chat.queue.sync();
  const old = releaseOld;
  server.get = () => new Promise(() => {});
  await typeText(chat, "not yet listed");
  await enter(chat);
  await settle();
  old();
  await settle();
  assert.deepEqual(steerRows(chat).map(rowText), ["not yet listed"]);
});

test("a POST answer that comes after the message was delivered does not bring its row back", async (t) => {
  const { chat, server } = await composer(t);
  let release;
  server.steer = () => new Promise((resolve) => { release = () => resolve({ handled: "steered", steer_id: "s1" }); });
  await typeText(chat, "quick one");
  await enter(chat);
  await flush();
  server.queue = withSteers(steerItem("s1", "quick one"));
  await chat.queue.sync();
  assert.equal(steerRows(chat).length, 1);
  server.queue = EMPTY;
  await chat.queue.sync();
  server.get = () => new Promise(() => {});
  release();
  await settle();
  assert.equal(steerRows(chat).length, 0);
});

test("a live user_steer reads the list again at once; other live events do not", async (t) => {
  const { chat, calls, server } = await waiting(t, steerItem("s1", "one"));
  const emit = (events) => { for (const listener of server.live) listener({ events }); };
  const reads = calls.get.length;
  emit([{ kind: "tool_call" }]);
  await settle();
  assert.equal(calls.get.length, reads);
  server.queue = EMPTY;
  const delivered = { kind: "user_steer", text: "one" };
  emit([delivered]);
  emit([delivered]);
  await settle();
  assert.equal(calls.get.length, reads + 1, "once for one event");
  assert.equal(steerRows(chat).length, 0);
});

test("leaving the page stops listening to the live events", async (t) => {
  const { chat, server } = await waiting(t, steerItem("s1", "one"));
  assert.equal(server.live.size, 1);
  chat.composerCleanup();
  assert.equal(server.live.size, 0);
});

test("Remove deletes the steered message: the row goes, the box is left as it is, nothing is queued", async (t) => {
  const { chat, calls } = await waiting(t, steerItem("s1", "drop me"), steerItem("s2", "keep me"));
  await typeText(chat, "half written");
  await rowButton(steerRows(chat)[0], "Remove").click();
  await settle();
  assert.deepEqual(calls.withdraw, [{ turnId: "turn-1", steerId: "s1" }]);
  assert.deepEqual(steerRows(chat).map(rowText), ["keep me"]);
  assert.equal(chat.textarea.value, "half written");
  assert.equal(calls.post.length, 0);
});

test("a list read that started before the removal does not bring the row back", async (t) => {
  const { chat, server } = await waiting(t, steerItem("s1", "drop me"));
  const before = server.queue;
  let releaseOld;
  server.get = () => new Promise((resolve) => { releaseOld = () => resolve(before); });
  void chat.queue.sync();
  await rowButton(steerRows(chat)[0], "Remove").click();
  releaseOld();
  await settle();
  assert.equal(steerRows(chat).length, 0);
});

test("while a removal waits, the row's buttons are off and a second press sends nothing; other rows stay usable", async (t) => {
  const { chat, calls, server } = await waiting(t, steerItem("s1", "one"), steerItem("s2", "two"));
  let release;
  server.withdraw = () => new Promise((resolve) => { release = () => resolve({ withdrawn: true, text: "one" }); });
  const [first, second] = steerRows(chat);
  void rowButton(first, "Remove").click();
  await flush();
  assert.equal(rowButton(first, "Remove").disabled, true);
  assert.equal(rowButton(first, "Edit").disabled, true);
  assert.equal(rowButton(second, "Remove").disabled, false);
  void rowButton(first, "Remove").click();
  void rowButton(first, "Edit").click();
  await chat.queue.sync();
  assert.equal(rowButton(steerRows(chat)[0], "Edit").disabled, true, "a read does not turn them on again");
  release();
  await settle();
  assert.equal(calls.withdraw.length, 1);
  assert.deepEqual(steerRows(chat).map(rowText), ["two"]);
});

test("Edit puts the text back in the box and focuses it", async (t) => {
  const { chat } = await waiting(t, steerItem("s1", "line one\nline two"));
  await rowButton(steerRows(chat)[0], "Edit").click();
  await settle();
  assert.equal(chat.textarea.value, "line one\nline two");
  assert.equal(document.activeElement, chat.textarea);
  assert.equal(steerRows(chat).length, 0);
  assert.equal(loadDraft(conversationDraftKey(KEY)).text, "line one\nline two");
});

test("Edit with something half written: the taken-back text comes first, then what was written; the draft is saved", async (t) => {
  const { chat } = await waiting(t, steerItem("s1", "taken back"));
  await typeText(chat, "half written");
  await rowButton(steerRows(chat)[0], "Edit").click();
  await settle();
  assert.equal(chat.textarea.value, "taken back\nhalf written");
  assert.equal(loadDraft(conversationDraftKey(KEY)).text, "taken back\nhalf written");
});

test("Edit answered after the conversation was switched: the text goes into the old conversation's draft only", async (t) => {
  const { chat, server } = await waiting(t, steerItem("s1", "taken back"));
  let release;
  server.withdraw = () => new Promise((resolve) => { release = () => resolve({ withdrawn: true, text: "taken back" }); });
  saveDraft(conversationDraftKey(KEY), { text: "left behind", attachments: [] });
  void rowButton(steerRows(chat)[0], "Edit").click();
  await flush();
  server.queue = EMPTY;
  chat.conversationKey = "chat:other";
  chat.textarea.value = "other words";
  chat.queue.follow();
  release();
  await settle();
  assert.equal(chat.textarea.value, "other words");
  assert.equal(loadDraft(conversationDraftKey(KEY)).text, "taken back\nleft behind");
});

test("Edit answered after the page was opened again: the text goes into the box that now shows the conversation", async (t) => {
  const first = await waiting(t, steerItem("s1", "taken back"));
  let release;
  first.server.withdraw = () => new Promise((resolve) => { release = () => resolve({ withdrawn: true, text: "taken back" }); });
  void rowButton(steerRows(first.chat)[0], "Edit").click();
  await flush();
  first.chat.isAlive = () => false;
  const second = await composer(t);
  second.chat.textarea.value = "typed on the new page";
  release();
  await settle();
  assert.equal(second.chat.textarea.value, "taken back\ntyped on the new page");
});

for (const [code, text] of [
  ["already_delivered", "Already sent to the agent, so it can no longer be changed."],
  ["unconfirmed", "Could not confirm the removal. It may still reach the agent."],
]) {
  test(`409 ${code}: the message says so where queue failures do, the list is read again, the box is untouched`, async (t) => {
    const { chat, calls, server } = await waiting(t, steerItem("s1", "one"));
    await typeText(chat, "half written");
    server.withdraw = () => {
      if (code === "already_delivered") server.queue = EMPTY;
      throw failure(409, code);
    };
    const reads = calls.get.length;
    await rowButton(steerRows(chat)[0], "Edit").click();
    await settle();
    const line = strip(chat).all("div").find((node) => node.className === "chat-queue-message");
    assert.equal(line.textContent, text);
    assert.equal(line.hidden, false);
    assert.equal(strip(chat).hidden, false);
    assert.equal(calls.get.length, reads + 1);
    assert.equal(chat.textarea.value, "half written");
    assert.equal(steerRows(chat).length, code === "already_delivered" ? 0 : 1);
    if (code === "unconfirmed") assert.equal(rowButton(steerRows(chat)[0], "Remove").disabled, false, "it can be tried again");
  });
}

test("404 (the turn has ended): the list is read again and nothing else is said", async (t) => {
  const { chat, calls, server } = await waiting(t, steerItem("s1", "one"));
  server.withdraw = () => { server.queue = { ...EMPTY, items: [item(3, "one")] }; throw failure(404, "not_found"); };
  const reads = calls.get.length;
  await rowButton(steerRows(chat)[0], "Remove").click();
  await settle();
  assert.equal(calls.get.length, reads + 1);
  assert.equal(steerRows(chat).length, 0);
  assert.equal(strip(chat).all("p").length, 0, "no failure line");
});

test("a removal with no answer is sent again after a second; the 200 of the second try is taken as usual", async (t) => {
  const { chat, calls, server } = await waiting(t, steerItem("s1", "one"));
  t.mock.timers.enable({ apis: ["setTimeout"] });
  await typeText(chat, "half written");
  server.withdraw = () => {
    if (calls.withdraw.length === 1) noAnswer();
    server.queue = EMPTY;
    return { withdrawn: true, text: "one" };
  };
  void rowButton(steerRows(chat)[0], "Edit").click();
  await settle();
  await pass(t, 999);
  assert.equal(calls.withdraw.length, 1, "not before a second has passed");
  assert.equal(rowButton(steerRows(chat)[0], "Edit").disabled, true);
  assert.equal(rowButton(steerRows(chat)[0], "Remove").disabled, true);
  assert.equal(chat.textarea.value, "half written");
  await pass(t, 1);
  assert.equal(calls.withdraw.length, 2);
  assert.deepEqual(calls.withdraw[1], calls.withdraw[0], "the same DELETE");
  assert.equal(chat.textarea.value, "one\nhalf written");
  assert.equal(steerRows(chat).length, 0);
  assert.equal(messageLine(chat).textContent, "");
});

test("Edit with no answer three times: the text at hand goes back before what was written, and the failure is shown", async (t) => {
  const { chat, calls, server } = await waiting(t, steerItem("s1", "one"));
  t.mock.timers.enable({ apis: ["setTimeout"] });
  await typeText(chat, "half written");
  server.withdraw = noAnswer;
  const reads = calls.get.length;
  void rowButton(steerRows(chat)[0], "Edit").click();
  await settle();
  await pass(t, 1000);
  assert.equal(calls.withdraw.length, 2);
  assert.equal(chat.textarea.value, "half written", "still waiting");
  assert.equal(messageLine(chat).textContent, "");
  await pass(t, 1000);
  assert.equal(calls.withdraw.length, 3);
  assert.equal(chat.textarea.value, "one\nhalf written");
  assert.equal(loadDraft(conversationDraftKey(KEY)).text, "one\nhalf written");
  assert.equal(document.activeElement, chat.textarea);
  assert.equal(messageLine(chat).textContent, UNCONFIRMED);
  assert.equal(calls.get.length, reads + 1, "the list is read again");
  assert.equal(rowButton(steerRows(chat)[0], "Edit").disabled, false, "the Host still lists it");
  await pass(t, 10000);
  assert.equal(calls.withdraw.length, 3, "no fourth try");
});

for (const status of [404, 503]) {
  test(`a lost answer, then ${status}: it may have been taken back, so an Edit still returns the text`, async (t) => {
    const { chat, calls, server } = await waiting(t, steerItem("s1", "one"));
    t.mock.timers.enable({ apis: ["setTimeout"] });
    server.withdraw = () => {
      if (calls.withdraw.length === 1) noAnswer();
      server.queue = EMPTY;
      throw failure(status, "gone");
    };
    void rowButton(steerRows(chat)[0], "Edit").click();
    await settle();
    await pass(t, 1000);
    assert.equal(calls.withdraw.length, 2);
    assert.equal(chat.textarea.value, "one");
    assert.equal(messageLine(chat).textContent, UNCONFIRMED);
  });
}

test("Remove with no answer three times: the box is left as it is, the failure is shown, the list is read again", async (t) => {
  const { chat, calls, server } = await waiting(t, steerItem("s1", "one"));
  t.mock.timers.enable({ apis: ["setTimeout"] });
  await typeText(chat, "half written");
  // A body cut off part way has no status either.
  server.withdraw = () => { server.queue = EMPTY; throw new TypeError("terminated"); };
  const reads = calls.get.length;
  void rowButton(steerRows(chat)[0], "Remove").click();
  await settle();
  await pass(t, 1000);
  await pass(t, 1000);
  assert.equal(calls.withdraw.length, 3);
  assert.equal(chat.textarea.value, "half written");
  assert.equal(messageLine(chat).textContent, UNCONFIRMED);
  assert.equal(calls.get.length, reads + 1);
  assert.equal(steerRows(chat).length, 0);
  assert.equal(strip(chat).hidden, false, "the failure line is still to be read");
});

test("the row leaving the list during the retries does not lose the text of an Edit", async (t) => {
  const { chat, server } = await waiting(t, steerItem("s1", "one"));
  t.mock.timers.enable({ apis: ["setTimeout"] });
  server.withdraw = noAnswer;
  void rowButton(steerRows(chat)[0], "Edit").click();
  await settle();
  server.queue = EMPTY;
  await chat.queue.sync();
  assert.equal(steerRows(chat).length, 0);
  await pass(t, 1000);
  await pass(t, 1000);
  assert.equal(chat.textarea.value, "one");
});

for (const [name, answer] of [
  ["a 200", () => ({ withdrawn: true, text: "one" })],
  ["no answer at all", noAnswer],
]) {
  test(`the conversation is switched between the tries, then ${name}: only the old conversation's draft gets the text`, async (t) => {
    const { chat, calls, server } = await waiting(t, steerItem("s1", "one"));
    t.mock.timers.enable({ apis: ["setTimeout"] });
    saveDraft(conversationDraftKey(KEY), { text: "left behind", attachments: [] });
    server.withdraw = () => (calls.withdraw.length === 1 ? noAnswer() : answer());
    void rowButton(steerRows(chat)[0], "Edit").click();
    await settle();
    server.queue = EMPTY;
    chat.conversationKey = "chat:other";
    chat.textarea.value = "other words";
    chat.queue.follow();
    await pass(t, 1000);
    await pass(t, 1000);
    assert.equal(loadDraft(conversationDraftKey(KEY)).text, "one\nleft behind");
    assert.equal(chat.textarea.value, "other words");
    assert.equal(messageLine(chat).textContent, "", "nothing is said about it on the other conversation");
    assert.equal(strip(chat).hidden, true);
  });
}

test("the page opened again between the tries: the row stays held, and the new page takes the result", async (t) => {
  const first = await waiting(t, steerItem("s1", "one"));
  t.mock.timers.enable({ apis: ["setTimeout"] });
  first.server.withdraw = noAnswer;
  void rowButton(steerRows(first.chat)[0], "Edit").click();
  await settle();
  first.chat.isAlive = () => false;
  const second = await composer(t);
  let tries = 0;
  second.server.withdraw = () => { tries += 1; noAnswer(); };
  second.server.queue = withSteers(steerItem("s1", "one"));
  await second.chat.queue.sync();
  const row = () => steerRows(second.chat)[0];
  assert.equal(rowButton(row(), "Edit").disabled, true);
  assert.equal(rowButton(row(), "Remove").disabled, true);
  void rowButton(row(), "Edit").click();
  await settle();
  assert.equal(tries, 0, "not sent a second time");
  await pass(t, 1000);
  await pass(t, 1000);
  assert.equal(tries, 2, "the retries of the first press");
  assert.equal(second.chat.textarea.value, "one", "once");
  assert.equal(messageLine(second.chat).textContent, UNCONFIRMED);
  assert.equal(rowButton(row(), "Edit").disabled, false);
});
