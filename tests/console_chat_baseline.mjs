
import assert from "node:assert/strict";
import { test as nodeTest } from "node:test";
import { withChatCatalog } from "./support/chat-catalog.mjs";
import { pathToFileURL } from "node:url";
import { join } from "node:path";
import { mixedSessions, pageOf } from "./support/chat-sessions-fixture.mjs";
import { installFakeDom, flush } from "./support/fake-dom.mjs";

installFakeDom();
globalThis.location = { hash: "#/chat", pathname: "/admin/ui", search: "", assign() {} };
globalThis.history = { replaceState() {} };

function createMemoryStorage() {
  const map = new Map();
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => { map.set(k, String(v)); },
    removeItem: (k) => { map.delete(k); },
    clear: () => { map.clear(); },
  };
}
globalThis.sessionStorage = createMemoryStorage();

const consoleDir = process.argv[2] || join(process.cwd(), "assets/console");
const load = (mod) => import(pathToFileURL(join(consoleDir, "js", mod)));
const { api } = await load("core/api.js");
const { el } = await load("core/dom.js");
const { renderChat } = await load("pages/chat/index.js");
const { turnStore } = await load("pages/chat/turn-store.js");

const main = el("main");
document.body.append(main);

const config = {
  aliases: {
    "local-claude": { connection: "r-claude", place: "local", cwd: "/tmp/ws" },
  },
  connections: {
    "r-claude": { driver: "claude.agent-sdk" },
  },
  pools: {},
};
const test = withChatCatalog(nodeTest, api, config);
const { mountComposer } = await load("pages/chat/composer.js");
const { mountConversation } = await load("pages/chat/conversation.js");
const { initialSelection, requestFields } = await load("pages/chat/selection/selection-model.js");

async function render(t, sessions = async () => ({ items: [], total: 0 })) {
  sessionStorage.clear();
  turnStore._resetForTest();
  api.sessions = sessions;
  api.projects = async () => ({ items: [] });
  api.chatTurns = async () => ({ turns: [] });
  api.interactionEvents = async () => ({ items: [] });
  t.after(await renderChat(main, { config, rest: [] }));
  await flush();
}

async function composer(t, settings) {
  const catalog = await api.componentsCatalog();
  const chat = {
    main, config, catalog, turns: [], attachments: [],
    conversationKey: settings ? "chat:existing" : null,
    initialSelection: (sessionSettings) => initialSelection({ catalog, sessionSettings }),
    requestModel: () => requestFields(chat.selection).model,
    renderSessionList() {}, isAlive: () => true,
  };
  chat.selection = chat.initialSelection(settings);
  mountComposer(chat);
  mountConversation(chat);
  t.after(() => chat.conversationCleanup?.());
  return chat;
}

test("load more requests the next offset from the raw session count", async (t) => {
  const items = mixedSessions();
  const calls = [];
  await render(t, async (limit, offset, { q }) => {
    calls.push([limit, offset]);
    return pageOf(items, { limit, offset, q });
  });
  assert.deepEqual(calls, [[50, 0]]);
  await main.all("button").find((b) => b.textContent.startsWith("Load more")).click();
  await flush();
  assert.deepEqual(calls, [[50, 0], [50, 50]]);
});

test("enter with keyCode 229 does not submit", async (t) => {
  const chat = await composer(t);
  let submissions = 0;
  chat.submitMessage = () => { submissions++; };
  chat.textarea.value = "入力中";
  await chat.textarea.fire("input");
  const enter = { key: "Enter", shiftKey: false, isComposing: false, preventDefault() {} };
  await chat.textarea.fire("keydown", { ...enter, keyCode: 229 });
  assert.equal(submissions, 0);
  await chat.textarea.fire("keydown", { ...enter, keyCode: 13 });
  assert.equal(submissions, 1);
});

test("new chat does not inherit full approval from the open conversation", async (t) => {
  const settings = { alias: "local-claude", approval: "full", cwd: "/tmp/previous" };
  const chat = await composer(t, settings);
  assert.equal(chat.selection.approval, "full");
  assert.equal(chat.selection.folder, settings.cwd);
  chat.resetToNewChat();
  assert.notEqual(chat.selection.approval, "full");
  assert.notEqual(chat.selection.folder, settings.cwd);
});

test("sending from a new chat keeps the same textarea node", async (t) => {
  let requests = 0;
  api.chatStream = async () => {
    requests++;
    return new Response("data: [DONE]\n\n");
  };
  await render(t);
  const textarea = main.all("textarea")[0];
  textarea.value = "Hello";
  await textarea.fire("input");
  await main.all("form").at(-1).fire("submit", { preventDefault() {} });
  await flush();
  assert.equal(requests, 1);
  assert.equal(main.all("textarea")[0], textarea);
});
