// Chat conversation: the history line for an auto-wake limit sits after the response, hides while the wake footer
// shows the same fact, and the conversation reaches the response bubble for agent and event updates.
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
const { api } = await load("core/api.js");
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

async function conversation(t) {
  const main = el("main");
  document.body.replaceChildren(main);
  const catalog = await api.componentsCatalog();
  const alias = catalog.aliases[0];
  alias.compose = { cwd: config.aliases[alias.name].cwd, approval: "ask-all" };
  const chat = {
    main, config, catalog, turns: [], attachments: [],
    conversationKey: "chat:limited",
    initialSelection: (settings) => initialSelection({ catalog, sessionSettings: settings }),
    requestModel: () => requestFields(chat.selection).model,
    renderSessionList() {}, isAlive: () => true, isStreaming: () => false,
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
  return chat;
}

const limitedTurn = {
  id: 7,
  prompt: "Keep going",
  response: "Waiting for the children.",
  model: "local-claude",
  status: "completed",
  metadata: { wake_limit_reached: { limit: 30, count: 30 } },
};

const stopped = { agents: [], chain: { count: 30, limit: 30, stopped: true }, wake_error: null };
const running = { agents: [], chain: { count: 0, limit: 30, stopped: false }, wake_error: null };

const children = (chat) => chat.messagesEl.children;
const articleOf = (chat) => children(chat).find((node) => node.classList.contains("chat-msg--assistant"));
const limitLineOf = (chat) => children(chat).find((node) => node.wakeLimitLine === true);
const footerOf = (chat) => children(chat).find((node) => node.className.includes("chat-notice-divider--status"));

test("the limit line follows the response, and hides while the wake footer shows the same fact", async (t) => {
  const chat = await conversation(t);
  chat.turns = [limitedTurn];
  chat.renderTurns();
  await flush();

  const article = articleOf(chat);
  const line = limitLineOf(chat);
  assert.ok(article, "the response bubble is found by its class");
  assert.ok(line, "the limit line is rendered");
  assert.equal(children(chat).at(-1), line, "the line is the last node");
  assert.equal(children(chat).at(-2), article, "the response bubble sits right before it");
  assert.equal(line.hidden, false);
  assert.match(line.textContent, /Auto-wake paused after 30 wakes \(limit 30\)\./);

  chat.updateConversationAgents(stopped);
  await flush();
  assert.ok(footerOf(chat), "the existing footer is shown");
  assert.equal(line.hidden, true, "the same fact is not shown twice");

  chat.updateConversationAgents(running);
  await flush();
  assert.equal(footerOf(chat), undefined, "the footer goes once the chain runs again");
  assert.equal(line.hidden, false, "the line stays as the turn's record");
});

test("updateConversationAgents and hydrateHistoricalTurns reach the response bubble of a limited turn", async (t) => {
  const chat = await conversation(t);
  chat.turns = [limitedTurn];
  chat.renderTurns();
  await flush();

  const article = articleOf(chat);
  const agentsSeen = [];
  const hydrated = [];
  const syncAgents = article.syncAgents;
  const hydrateEvents = article.hydrateEvents;
  article.syncAgents = (agents) => { agentsSeen.push(agents); return syncAgents(agents); };
  article.hydrateEvents = (items) => { hydrated.push(items); return hydrateEvents(items); };

  const detail = { agents: [{ task_id: "t-1", agent: "writer", status: "running" }], chain: stopped.chain, wake_error: null };
  chat.updateConversationAgents(detail);
  assert.equal(agentsSeen.length, 1, "agents reach the response bubble");
  assert.deepEqual(agentsSeen[0], detail.agents);

  chat.hydrateHistoricalTurns();
  assert.equal(hydrated.length, 1, "events reach the response bubble, not the limit line");
});

test("the events of several turns that come in during one frame are filled in together", async (t) => {
  const chat = await conversation(t);
  const frames = [];
  const original = globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame = (run) => frames.push(run);
  t.after(() => { globalThis.requestAnimationFrame = original; });
  let filled = 0;
  chat.hydrateHistoricalTurns = () => { filled += 1; };
  chat.scheduleHydration();
  chat.scheduleHydration();
  assert.deepEqual([filled, frames.length], [0, 1]);
  frames.pop()();
  assert.equal(filled, 1);
  chat.scheduleHydration();
  assert.equal(frames.length, 1, "later events get a frame of their own");
});
