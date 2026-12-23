// What the agent's tools changed during a turn (the working folder, the title) reaches the open chat: the next send
// carries the new folder instead of the one the page had.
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

test("the_next_send_uses_the_folder_and_title_the_turn_set", async (t) => {
  resetMocks();
  useFocusView(t, false);
  let cwd = null;
  let customTitle = null;
  api.sessionDetail = async () => ({
    title: customTitle ?? "First words", custom_title: customTitle, settings: { cwd }, turns: [],
  });
  const sent = [];
  api.chatStream = async (body, opts) => {
    sent.push(body);
    // The agent moves the folder and renames the conversation while the first turn runs.
    if (sent.length === 1) { cwd = "/tmp/ws/tree"; customTitle = "Renamed by the agent"; }
    return sse(`t-${sent.length}`, 200 + sent.length, `Reply ${sent.length}`, opts.conversationKey);
  };
  const cleanup = await renderChat(main, { config, rest: [] });
  try {
    await flush();
    const ta = main.all("textarea")[0];
    const submit = async (text) => {
      ta.value = text;
      await ta.fire("input");
      await main.all("form").at(-1).fire("submit", { preventDefault() {} });
      for (let i = 0; i < 5; i += 1) await flush();
    };
    await submit("First prompt");
    assert.equal(titleText(), "Renamed by the agent");
    await submit("Second prompt");
    assert.equal(sent.length, 2);
    assert.equal(sent[1].cwd, "/tmp/ws/tree");
  } finally {
    cleanup();
  }
});
