// Chat composer: while a turn runs, text in the box turns Stop into Queue, Enter queues the message on the Host,
// and the strip above the box lists the queue (edit, delete, the hold band). A conversation switch drops stale answers.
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

const config = {
  aliases: { "local-claude": { connection: "r-claude", place: "local", cwd: "/tmp/ws" } },
  connections: { "r-claude": { driver: "claude.agent-sdk" } },
  pools: {},
};
const test = withChatCatalog(nodeTest, api, config);

const EMPTY = { items: [], held: null, idle: true };
const item = (id, text, extra = {}) => ({ id, text, attachments: 0, images: 0, size_bytes: text.length, settings: {}, created_at: "t", edited_at: null, ...extra });

async function composer(t, { key = "chat:queue", running = true } = {}) {
  const main = el("main");
  document.body.replaceChildren(main);
  const catalog = await api.componentsCatalog();
  const alias = catalog.aliases[0];
  alias.compose = { cwd: config.aliases[alias.name].cwd, approval: "ask-all" };
  const calls = { get: [], post: [], patch: [], del: [], clear: 0, sendNow: 0, submits: 0, synced: 0, stopped: 0, origins: [] };
  const saved = { ...api };
  t.after(() => Object.assign(api, saved));
  const chat = {
    main, config, catalog, turns: [], attachments: [],
    conversationKey: key,
    initialSelection: (settings) => initialSelection({ catalog, sessionSettings: settings }),
    requestModel: () => requestFields(chat.selection).model,
    renderSessionList() {}, isAlive: () => true, isStreaming: () => running, isStopping: () => false,
    submitMessage: async () => { calls.submits += 1; },
    stopStream: async (origin) => { calls.stopped += 1; calls.origins.push(origin); },
  };
  chat.selection = chat.initialSelection(null);
  chat.sessionEvents = {
    getTurnEventsState: () => ({ status: TURN_EVENTS_STATE.LOADED, items: [] }),
    loadTurnEvents: async () => [],
    setTurns() {},
  };
  const server = { queue: EMPTY };
  Object.assign(api, {
    chatQueue: async (k) => { calls.get.push(k); return server.queue; },
    enqueueChatMessage: async (k, content, settings) => {
      calls.post.push({ k, content, settings });
      if (server.reject) throw server.reject;
      server.queue = { ...server.queue, items: [...server.queue.items, item(calls.post.length, typeof content === "string" ? content : content[0].text)] };
      return { item: server.queue.items.at(-1), flushed: false, queue: server.queue };
    },
    editQueuedMessage: async (k, id, text) => {
      calls.patch.push({ k, id, text });
      server.queue = { ...server.queue, items: server.queue.items.map((it) => (it.id === id ? { ...it, text, edited_at: "t2" } : it)) };
      return { item: {}, queue: server.queue };
    },
    deleteQueuedMessage: async (k, id) => {
      calls.del.push({ k, id });
      server.queue = { ...server.queue, items: server.queue.items.filter((it) => it.id !== id) };
      return { queue: server.queue };
    },
    clearChatQueue: async () => { calls.clear += 1; server.queue = EMPTY; return { deleted: 1, queue: EMPTY }; },
    sendQueueNow: async () => { calls.sendNow += 1; server.queue = EMPTY; return { started: true, queue: EMPTY }; },
    chatTurns: async () => { calls.synced += 1; return { turns: [] }; },
  });
  mountComposer(chat);
  mountConversation(chat);
  t.after(() => chat.conversationCleanup?.());
  chat.setRunning = (value) => { running = value; chat.isStreaming = () => value; chat.syncSendButton(); };
  return { chat, calls, server };
}

const sendButton = (chat) => chat.composerForm.all("button").find((node) => node.className.includes("chat-send-btn"));
const strip = (chat) => chat.queue.node;
const typeText = async (chat, text) => { chat.textarea.value = text; await chat.textarea.fire("input"); };
const enter = (chat) => chat.textarea.fire("keydown", { key: "Enter", preventDefault() {} });
const buttonNamed = (chat, label) => strip(chat).all("button").find((node) => node.textContent === label);

test("while a turn runs, text in the box makes the button Queue; an empty box keeps Stop", async (t) => {
  const { chat } = await composer(t);
  chat.syncSendButton();
  assert.equal(sendButton(chat).getAttribute("aria-label"), "Stop");
  assert.match(sendButton(chat).className, /btn-danger/);
  await typeText(chat, "next step");
  assert.equal(sendButton(chat).getAttribute("aria-label"), "Queue");
  assert.doesNotMatch(sendButton(chat).className, /btn-danger/);
  assert.equal(sendButton(chat).disabled, false);
  await typeText(chat, "");
  assert.equal(sendButton(chat).getAttribute("aria-label"), "Stop");
  chat.setRunning(false);
  await typeText(chat, "hello");
  assert.equal(sendButton(chat).getAttribute("aria-label"), "Send", "idle: the usual Send");
});

test("Enter while running queues the composed message with the send settings, then empties the box", async (t) => {
  const { chat, calls } = await composer(t);
  await typeText(chat, "  and also this  ");
  await enter(chat);
  await flush();
  assert.equal(calls.post.length, 1);
  assert.equal(calls.post[0].k, "chat:queue");
  assert.equal(calls.post[0].content, "and also this", "the text a normal send would carry");
  const fields = requestFields(chat.selection, chat.catalog);
  assert.deepEqual(calls.post[0].settings, { model: fields.model, selection: fields.selection ?? null, cwd: fields.cwd ?? null, approvals: true });
  assert.equal(chat.textarea.value, "", "queued: the box is emptied");
  assert.equal(strip(chat).hidden, false);
  assert.match(strip(chat).textContent, /and also this/);
  assert.equal(sendButton(chat).getAttribute("aria-label"), "Stop", "the empty box is Stop again");
});

test("an attached text file travels in the composed content and shows as a count", async (t) => {
  const { chat, calls, server } = await composer(t);
  chat.attachments.push({ kind: "text", name: "a.txt", size: 3, text: "abc" });
  await typeText(chat, "see file");
  await enter(chat);
  await flush();
  assert.match(calls.post[0].content, /<attached_file name="a.txt">\nabc\n<\/attached_file>\n\nsee file/);
  assert.deepEqual(chat.attachments, []);
  server.queue = { ...EMPTY, items: [item(9, "see file", { attachments: 1, images: 2 })] };
  await chat.queue.sync();
  assert.match(strip(chat).textContent, /1 file · 2 images/);
});

const idle = () => new ApiError(409, "idle", { error: { code: "idle" } });

test("409 idle, the screen still says running: nothing is queued, nothing is sent twice, the text stays", async (t) => {
  const { chat, calls, server } = await composer(t);
  server.reject = idle();
  await typeText(chat, "now free");
  await enter(chat);
  await flush();
  assert.equal(calls.submits, 0);
  assert.equal(chat.textarea.value, "now free");
  assert.match(chat.errorArea.textContent, /Send again in a moment/);
});

test("409 idle, once the screen has caught up: the normal send runs instead", async (t) => {
  const { chat, calls, server } = await composer(t);
  server.reject = idle();
  const turns = api.chatTurns;
  api.chatTurns = async () => { chat.isStreaming = () => false; return turns(); };
  await typeText(chat, "now free");
  await enter(chat);
  await flush();
  assert.equal(calls.post.length, 1, "the queue was tried first");
  assert.equal(calls.submits, 1, "then the normal send");
  assert.equal(chat.textarea.value, "now free", "the normal send takes the text itself");
});

test("a refusal (queue full) is shown and the text stays", async (t) => {
  const { chat, server } = await composer(t);
  server.reject = new ApiError(409, "full", { error: { code: "queue_full" } });
  await typeText(chat, "one more");
  await enter(chat);
  await flush();
  assert.equal(chat.textarea.value, "one more");
  assert.match(chat.errorArea.textContent, /queue is full/);
});

test("the list edits and deletes rows; the hold band offers Send now and Discard all", async (t) => {
  const { chat, calls, server } = await composer(t);
  server.queue = { items: [item(1, "first\nline"), item(2, "second")], held: { reason: "stopped", held_at: "t" }, idle: true };
  await chat.queue.sync();
  assert.match(strip(chat).textContent, /Queued messages are on hold \(the last turn was stopped\)/);
  assert.match(strip(chat).textContent, /first line/, "a newline reads as a space in the row");
  // The strip sits between the notice strip and the box.
  const kids = chat.composerForm.children;
  assert.equal(kids.indexOf(strip(chat)), kids.indexOf(chat.sendNotice.node) + 1);
  assert.equal(kids[kids.indexOf(strip(chat)) + 1].className, "chat-composer-box");

  await buttonNamed(chat, "Edit").fire("click");
  const field = strip(chat).all("textarea")[0];
  field.value = "first, edited";
  await field.fire("input");
  await buttonNamed(chat, "Save").fire("click");
  await flush();
  assert.deepEqual(calls.patch, [{ k: "chat:queue", id: 1, text: "first, edited" }]);
  assert.match(strip(chat).textContent, /first, edited/);
  assert.equal(strip(chat).all("textarea").length, 0, "saved: back to the row");

  await buttonNamed(chat, "Delete").fire("click");
  await flush();
  assert.deepEqual(calls.del, [{ k: "chat:queue", id: 1 }]);

  await buttonNamed(chat, "Send now").fire("click");
  await flush();
  assert.equal(calls.sendNow, 1);
  assert.ok(calls.synced >= 1, "the new turn is picked up through the active turns");
  assert.equal(strip(chat).hidden, true);

  server.queue = { items: [item(3, "x")], held: { reason: "failed", held_at: "t" }, idle: true };
  await chat.queue.sync();
  await buttonNamed(chat, "Discard all").fire("click");
  await flush();
  assert.equal(calls.clear, 1);
  assert.equal(strip(chat).hidden, true);
});

test("an answer for the conversation that was left never reaches the new one", async (t) => {
  const { chat, calls } = await composer(t);
  let release;
  api.chatQueue = (key) => { calls.get.push(key); return new Promise((resolve) => { release = () => resolve({ items: [item(1, "old chat")], held: null, idle: true }); }); };
  const pending = chat.queue.sync();
  chat.conversationKey = "chat:other";
  api.chatQueue = async (key) => { calls.get.push(key); return { items: [item(7, "new chat")], held: null, idle: true }; };
  chat.syncSendButton();
  await flush();
  release();
  await pending;
  await flush();
  assert.match(strip(chat).textContent, /new chat/);
  assert.doesNotMatch(strip(chat).textContent, /old chat/);
  chat.conversationKey = null;
  chat.syncSendButton();
  assert.equal(strip(chat).hidden, true, "no conversation: nothing queued");
});

test("a turn that ends asks the Host for the queue again", async (t) => {
  const { chat, calls, server } = await composer(t);
  server.queue = { items: [item(1, "waiting")], held: null, idle: false };
  chat.syncSendButton();
  await flush();
  const before = calls.get.length;
  server.queue = { ...EMPTY, held: { reason: "failed", held_at: "t" } };
  chat.setRunning(false);
  await flush();
  assert.equal(calls.get.length, before + 1, "the end of the turn asks the Host again");
  assert.match(strip(chat).textContent, /on hold/);
});

test("I-5: the Host's turn is picked up when it runs while this screen is not streaming, not when the list merely empties", async (t) => {
  const { chat, calls, server } = await composer(t, { running: false });
  server.queue = { items: [item(1, "waiting")], held: null, idle: true };
  await chat.queue.sync();
  assert.equal(calls.synced, 0);
  server.queue = EMPTY;
  await chat.queue.sync();
  assert.equal(calls.synced, 0, "an emptied list on its own (a delete from another screen) is not a flush");
  server.queue = { items: [], held: null, idle: false };
  await chat.queue.sync();
  assert.equal(calls.synced, 1, "the Host runs a turn this screen does not stream: look for it");
  chat.setRunning(true);
  server.queue = { items: [], held: null, idle: false };
  await chat.queue.sync();
  assert.equal(calls.synced, 1, "already streaming: nothing to look for");
});

test("I-1: a running turn can always be stopped: when the text cannot be queued the button stays Stop and says why", async (t) => {
  const cases = [
    ["a changed model forks", (chat) => { chat.shouldForkOnSend = () => true; }, /new conversation/],
    ["the selection is loading", (chat) => { chat.loadingSelection = true; }, /still loading/],
    ["no model", (chat) => { chat.requestModel = () => ""; }, /no model/],
    ["deleting", (chat) => { chat.deleting = true; }, /deleted/],
    ["a handoff is blocked", (chat) => { chat.forkBlockedReason = "Cannot hand off here"; }, /Cannot hand off here/],
  ];
  let clock = 0;
  t.mock.method(performance, "now", () => clock);
  for (const [name, arrange, why] of cases) {
    const { chat, calls } = await composer(t);
    arrange(chat);
    await typeText(chat, "next");
    const button = sendButton(chat);
    assert.equal(button.getAttribute("aria-label"), "Stop", name);
    assert.match(button.getAttribute("title"), why, name);
    assert.equal(button.disabled, false, `${name}: Stop is never greyed out`);
    clock += 1000;
    await chat.composerForm.fire("submit", { preventDefault() {} });
    assert.equal(calls.stopped, 1, `${name}: pressing it stops the turn`);
    assert.equal(calls.post.length, 0, `${name}: nothing was queued`);
    await enter(chat);
    await flush();
    assert.equal(calls.post.length, 0, `${name}: Enter does not queue either`);
  }
  const { chat, calls } = await composer(t);
  await typeText(chat, "fine");
  await chat.composerForm.fire("submit", { preventDefault() {} });
  await flush();
  assert.equal(calls.stopped, 0, "Queue (not Stop) when it can be queued");
  assert.equal(calls.post.length, 1);
});

test("a submit right after the button turns into Stop does not stop the turn", async (t) => {
  let clock = 5000;
  t.mock.method(performance, "now", () => clock);
  const { chat, calls } = await composer(t);
  chat.syncSendButton();
  const press = () => chat.composerForm.fire("submit", { preventDefault() {} });
  clock += 999;
  chat.syncSendButton();
  await press();
  assert.equal(calls.stopped, 0, "a double click on Send");
  assert.equal(sendButton(chat).getAttribute("aria-label"), "Stop");
  assert.equal(sendButton(chat).disabled, false, "the button looks as usual");
  clock += 1;
  await press();
  assert.deepEqual(calls.origins, [{ source: "composer", elapsed_ms: 1000 }]);

  // Another conversation starts its own 1000 ms.
  clock += 5000;
  chat.conversationKey = "chat:other";
  chat.syncSendButton();
  await press();
  assert.equal(calls.stopped, 1);
  clock += 1500;
  await press();
  assert.deepEqual(calls.origins.at(-1), { source: "composer", elapsed_ms: 1500 });
});

test("I-2/I-4: a poll with the same answer redraws nothing; the open editor survives; only the hold band and errors are live", async (t) => {
  const { chat, server } = await composer(t);
  server.queue = { items: [item(1, "first"), item(2, "second")], held: { reason: "failed", held_at: "t" }, idle: true };
  await chat.queue.sync();
  const rowsBefore = strip(chat).all("li");
  const lead = strip(chat).all("div").find((node) => node.className === "chat-queue-lead");
  assert.equal(lead.textContent, "Queued", "a small label heads the list");
  assert.equal(lead.hidden, false);
  await chat.queue.sync();
  assert.deepEqual(strip(chat).all("li"), rowsBefore, "the same rows, not rebuilt");

  await buttonNamed(chat, "Edit").fire("click");
  const field = strip(chat).all("textarea")[0];
  field.value = "first, being typed";
  await field.fire("input");
  server.queue = { ...server.queue, items: [...server.queue.items, item(3, "third")] };
  await chat.queue.sync();
  assert.equal(strip(chat).all("textarea")[0], field, "the editor is not rebuilt (a composing IME would be cut)");
  assert.equal(field.value, "first, being typed");
  assert.match(strip(chat).textContent, /third/);

  const live = [strip(chat), ...strip(chat).all("div"), ...strip(chat).all("ul"), ...strip(chat).all("li")]
    .filter((node) => node.getAttribute("aria-live"));
  assert.deepEqual(live.map((node) => node.className), ["chat-queue-limit", "chat-queue-hold"], "only the two bands are live regions");

  server.queue = { ...EMPTY };
  await chat.queue.sync();
  assert.equal(strip(chat).hidden, false, "the edited row is gone, so the notice stays for a moment");
  assert.match(strip(chat).textContent, /sent or removed before your edit/, "minor 4");
});

test("minor 2: an error left with an empty queue goes at the next poll", async (t) => {
  const { chat, server } = await composer(t);
  server.queue = { items: [item(1, "one")], held: null, idle: true };
  await chat.queue.sync();
  api.deleteQueuedMessage = async () => { throw new ApiError(404, "No such queued message.", { error: { code: "not_found" } }); };
  server.queue = EMPTY;
  await buttonNamed(chat, "Delete").fire("click");
  await flush();
  assert.match(strip(chat).textContent, /No such queued message/, "shown right after the failure");
  await chat.queue.sync();
  assert.equal(strip(chat).hidden, true, "gone with the next poll");
});

test("minor 3: a slow answer from the conversation that was left does not clear the new one's busy mark", async (t) => {
  const { chat, calls, server } = await composer(t);
  server.queue = { items: [item(1, "a-one")], held: null, idle: true };
  await chat.queue.sync();
  let releaseA;
  api.deleteQueuedMessage = (k, id) => { calls.del.push({ k, id }); return new Promise((resolve) => { releaseA = () => resolve({ queue: EMPTY }); }); };
  await buttonNamed(chat, "Delete").fire("click");
  chat.conversationKey = "chat:b";
  api.chatQueue = async () => ({ items: [item(5, "b-one"), item(6, "b-two")], held: null, idle: true });
  chat.syncSendButton();
  await flush();
  const releaseB = [];
  api.deleteQueuedMessage = (k, id) => { calls.del.push({ k, id }); return new Promise((resolve) => { releaseB.push(() => resolve({ queue: EMPTY })); }); };
  const deleteB = () => strip(chat).all("button").filter((node) => node.textContent === "Delete");
  await deleteB()[0].fire("click");
  assert.equal(calls.del.length, 2, "the new conversation can act at once (its own busy mark)");
  releaseA();
  await flush();
  await deleteB()[0]?.fire("click");
  assert.equal(calls.del.length, 2, "A's answer arriving does not free B's operation");
  releaseB[0]();
});

test("minor 5/6: focus returns to the row's Edit after Save, to the box when the band goes; Send now is off while running", async (t) => {
  const { chat, server } = await composer(t);
  server.queue = { items: [item(1, "first")], held: { reason: "stopped", held_at: "t" }, idle: true };
  await chat.queue.sync();
  assert.equal(buttonNamed(chat, "Send now").disabled, true, "a turn is running");
  assert.match(strip(chat).all("button").find((node) => node.textContent === "Edit").getAttribute("aria-label"), /^Edit queued message: first$/);
  assert.match(strip(chat).all("button").find((node) => node.textContent === "Delete").getAttribute("aria-label"), /^Delete queued message: first$/);

  await buttonNamed(chat, "Edit").fire("click");
  const field = strip(chat).all("textarea")[0];
  field.value = "edited";
  await field.fire("input");
  await buttonNamed(chat, "Save").fire("click");
  await flush();
  assert.equal(document.activeElement, buttonNamed(chat, "Edit"), "back on the row's Edit");
  await buttonNamed(chat, "Edit").fire("click");
  await buttonNamed(chat, "Cancel").fire("click");
  assert.equal(document.activeElement, buttonNamed(chat, "Edit"), "Cancel too");
  await buttonNamed(chat, "Edit").fire("click");
  await strip(chat).all("textarea")[0].fire("keydown", { key: "Escape", preventDefault() {} });
  assert.equal(document.activeElement, buttonNamed(chat, "Edit"), "and Esc");

  chat.setRunning(false);
  server.queue = { ...server.queue, idle: true };
  await chat.queue.sync();
  assert.equal(buttonNamed(chat, "Send now").disabled, false, "idle: it can be sent");
  await buttonNamed(chat, "Send now").fire("click");
  await flush();
  assert.equal(document.activeElement, chat.textarea, "the band is gone: back to the box");

  server.queue = { items: [item(2, "x")], held: { reason: "failed", held_at: "t" }, idle: true };
  await chat.queue.sync();
  await buttonNamed(chat, "Discard all").fire("click");
  await flush();
  assert.equal(document.activeElement, chat.textarea);
});

test("minor 9: the edit is confirmed with the composer's send key", async (t) => {
  const { chat, calls, server } = await composer(t);
  server.queue = { items: [item(1, "first")], held: null, idle: true };
  await chat.queue.sync();
  const editOnce = async (event) => {
    await buttonNamed(chat, "Edit").fire("click");
    const field = strip(chat).all("textarea")[0];
    field.value = "changed";
    await field.fire("input");
    await field.fire("keydown", { preventDefault() {}, ...event });
    await flush();
  };
  await editOnce({ key: "Enter" });
  assert.equal(calls.patch.length, 1, "Enter (the default) saves");
  const previous = globalThis.localStorage;
  globalThis.localStorage = { getItem: () => "mod-enter", setItem() {} };
  t.after(() => { globalThis.localStorage = previous; });
  await editOnce({ key: "Enter" });
  assert.equal(calls.patch.length, 1, "under Ctrl+Enter, a plain Enter is a new line");
  await strip(chat).all("textarea")[0].fire("keydown", { key: "Enter", ctrlKey: true, preventDefault() {} });
  await flush();
  assert.equal(calls.patch.length, 2);
});

test("minor 7: what was typed while the POST was in flight stays; a conversation left meanwhile keeps its own draft minus what was queued", async (t) => {
  const { chat, calls } = await composer(t);
  let release;
  const post = api.enqueueChatMessage;
  api.enqueueChatMessage = (...args) => new Promise((resolve) => { release = () => resolve(post(...args)); });
  await typeText(chat, "queued part");
  const sending = enter(chat);
  await flush();
  chat.textarea.value = "queued part and more typed";
  release();
  await sending;
  await flush();
  assert.equal(chat.textarea.value, "and more typed", "only the queued part left the box");

  const { saveDraft, loadDraft } = await load("pages/chat/draft-store.js");
  const { conversationDraftKey } = await load("pages/chat/draft-store.js");
  const second = await composer(t, { key: "chat:away" });
  let releaseAway;
  const postAway = api.enqueueChatMessage;
  api.enqueueChatMessage = (...args) => new Promise((resolve) => { releaseAway = () => resolve(postAway(...args)); });
  await typeText(second.chat, "away text");
  const sentAway = enter(second.chat);
  await flush();
  saveDraft(conversationDraftKey("chat:away"), { text: "away text", attachments: [] });
  second.chat.conversationKey = "chat:elsewhere";
  second.chat.textarea.value = "";
  releaseAway();
  await sentAway;
  await flush();
  assert.equal(loadDraft(conversationDraftKey("chat:away")), null, "the queued draft of the left conversation is cleared");
  assert.equal(calls.post.length, 1);
});

test("I-3: a live turn carries queued from the list item, into the record and the head mark", async () => {
  const { createTurnRecord, applyTurnListItem } = await load("pages/chat/turn-reducer.js");
  const record = createTurnRecord({ conversationKey: "c", turnId: "t", status: "running", queued: 2 });
  assert.equal(record.queued, 2);
  assert.match(buildHeadDividers(record).textContent, /2 queued messages/);
  const later = createTurnRecord({ conversationKey: "c", turnId: "t", status: "running" });
  assert.equal(later.queued, null);
  assert.equal(applyTurnListItem(later, { queued: 3 }), true);
  assert.equal(later.queued, 3);
  assert.equal(applyTurnListItem(later, { queued: 3 }), false, "unchanged: no update");
});

const { renderHistoricalTurn, buildHeadDividers, headDividersKey } = await load("pages/chat/timeline.js");

test("a turn sent from the queue starts with an N queued messages mark, before its notice mark", () => {
  const queuedOnly = { id: 5, prompt: "a\n\nb", response: "ok", model: "local-claude", status: "completed", metadata: { queued: 2 } };
  const nodes = renderHistoricalTurn(queuedOnly);
  assert.match(nodes[0].textContent, /2 queued messages/);
  assert.match(nodes[0].className, /chat-notice-divider/, "same strip as the other notice lines");
  assert.equal(nodes.filter((node) => /queued message/.test(node.textContent) && /chat-notice-divider/.test(node.className)).length, 1);

  const both = { ...queuedOnly, prompt: "<agent-notification>\n<task-id>t1</task-id>\n<agent>writer</agent>\n<status>completed</status>\n</agent-notification>\n\nreal", metadata: { queued: 2 } };
  const head = buildHeadDividers(both);
  assert.match(head.textContent, /2 queued messages/);
  assert.match(head.textContent, /Sent with result from writer/);
  assert.ok(headDividersKey(both).includes("2 queued messages"));

  const plain = renderHistoricalTurn({ id: 6, prompt: "hi", response: "ok", model: "m", status: "completed" });
  assert.equal(plain.some((node) => /queued message/.test(node.textContent)), false);
  assert.equal(buildHeadDividers({ prompt: "hi" }), null);
  assert.equal(headDividersKey({ prompt: "hi" }), "");
});

const { createAgentsSync } = await load("pages/chat/agents-sync.js");

test("the agents poll asks for the queue of the open conversation on every cycle", async (t) => {
  const saved = { ...api };
  t.after(() => Object.assign(api, saved));
  api.agentsSummary = async () => ({ conversations: {} });
  api.conversationAgents = async () => null;
  api.chatTurns = async () => ({ turns: [] });
  const seen = [];
  const sync = createAgentsSync({
    getConversationKey: () => "chat:poll",
    getKnownTurnIds: () => new Set(),
    onQueue: (key) => seen.push(key),
    isAlive: () => true,
    intervalMs: 60_000,
  });
  sync.start();
  await flush();
  sync.refreshNow();
  await flush();
  sync.cleanup();
  assert.deepEqual(seen, ["chat:poll", "chat:poll"]);
});

test("a chat a usage limit stopped shows when it goes on; Resume now asks the Host and the strip goes away", async (t) => {
  const { chat, server } = await composer(t, { running: false });
  const asked = [];
  api.actOnChatLimit = async (key, action) => { asked.push([key, action]); server.queue = EMPTY; return { queue: EMPTY }; };
  server.queue = {
    items: [], held: { reason: "usage_limit", held_at: "t" }, idle: true,
    limit: { state: "ask", resume_at: null, resets_at: "2126-01-01T00:00:00Z" },
  };
  await chat.queue.sync();
  const band = (name) => strip(chat).children.find((node) => node.className === name);
  assert.match(band("chat-queue-limit").textContent, /^Usage limit reached\. It resets at .*Continue this chat then\?Continue thenResume nowCancel$/);
  assert.equal(band("chat-queue-hold").hidden, true, "nothing is queued, so one band says it");
  await buttonNamed(chat, "Resume now").fire("click");
  await flush();
  assert.deepEqual(asked, [["chat:queue", "now"]]);
  assert.equal(strip(chat).hidden, true);
});
