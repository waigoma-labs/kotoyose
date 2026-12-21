// Chat composer while a turn runs: the text goes into the running turn (steer), and the answer decides what the screen says.
// A turn the Console does not know yet, and a delegated turn (409 not_steerable), go to the queue; an image goes to the
// queue because steer carries text only; a held answer shows the hold band; a failed send keeps the text and reuses the
// request id when it is sent again.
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
  const calls = { get: [], steer: [], post: [], submits: 0, syncs: 0 };
  const server = { queue: EMPTY, steer: null, reject: null };
  const savedApi = { ...api };
  const savedStore = { get: turnStore.get, syncActiveTurns: turnStore.syncActiveTurns };
  t.after(() => {
    Object.assign(api, savedApi);
    Object.assign(turnStore, savedStore);
  });
  Object.assign(turnStore, {
    get: (key) => (key === KEY && turn ? { turnId: turn, status: "running" } : null),
    syncActiveTurns: async () => { calls.syncs += 1; },
  });
  Object.assign(api, {
    chatQueue: async (key) => { calls.get.push(key); return server.queue; },
    steerChatTurn: async (id, body) => {
      calls.steer.push({ id, body });
      if (server.steer) return server.steer(id, body);
      return { handled: "steered", confirmed: true };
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
  assert.equal(strip(chat).hidden, false);
  assert.match(strip(chat).textContent, /Steered: "change the plan" — applies after the current step/);
});

test("the Steered mark sits where the Queued label sits, and goes after a few reads of the list", async (t) => {
  const { chat } = await composer(t);
  await typeText(chat, "tighten the test");
  await enter(chat);
  await settle();
  const steeredMark = strip(chat).all("div").find((node) => node.className.includes("chat-queue-steered"));
  const queuedLabel = strip(chat).all("div").find((node) => node.className === "chat-queue-lead");
  assert.equal(steeredMark.hidden, false);
  assert.equal(steeredMark.textContent, 'Steered: "tighten the test" — applies after the current step');
  assert.equal(queuedLabel.textContent, "Queued");
  assert.equal(queuedLabel.hidden, true, "no queued items: the Queued label stays away");
  await chat.queue.sync();
  assert.equal(steeredMark.hidden, false, "still there after one read");
  await chat.queue.sync();
  await chat.queue.sync();
  assert.equal(steeredMark.hidden, true, "gone after a few reads");
  assert.equal(strip(chat).hidden, true, "and the strip hides with it");
});

test("a steer the Host could not confirm yet is shown as awaiting confirmation", async (t) => {
  const { chat, server } = await composer(t);
  server.steer = () => ({ handled: "steered", confirmed: false });
  await typeText(chat, "also check the logs");
  await enter(chat);
  await settle();
  assert.match(strip(chat).textContent, /Steered \(awaiting confirmation\): "also check the logs"/);
  assert.doesNotMatch(strip(chat).textContent, /applies after/);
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

test("the Steered mark goes once the list grows (the message came back to the queue)", async (t) => {
  const { chat, server } = await composer(t);
  await typeText(chat, "step one");
  await enter(chat);
  await settle();
  const mark = strip(chat).all("div").find((node) => node.className.includes("chat-queue-steered"));
  assert.equal(mark.hidden, false);
  server.queue = { ...EMPTY, items: [item(8, "step one")] };
  await chat.queue.sync();
  assert.equal(mark.hidden, true, "the list now holds it: the mark steps aside");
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

test("a steer that answers after the conversation was left does not show its mark on the new one; its stored draft loses the sent part", async (t) => {
  const { chat, server } = await composer(t);
  let release;
  server.steer = () => new Promise((resolve) => { release = () => resolve({ handled: "steered", confirmed: true }); });
  saveDraft(conversationDraftKey(KEY), { text: "change the plan", attachments: [] });
  await typeText(chat, "change the plan");
  await enter(chat);
  await flush();
  chat.conversationKey = "chat:left-behind";
  chat.textarea.value = "";
  chat.queue.follow();
  release();
  await settle();
  assert.doesNotMatch(strip(chat).textContent, /Steered/, "the new conversation shows nothing of it");
  assert.equal(loadDraft(conversationDraftKey(KEY)), null, "the sent text is gone from the left conversation's draft");
});

