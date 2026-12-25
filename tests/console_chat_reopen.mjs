// Opening a conversation again shows its last known state at once; the Host's answer then replaces it.

import assert from "node:assert/strict";
import { test as nodeTest } from "node:test";
import { withChatCatalog } from "./support/chat-catalog.mjs";
import { installFakeDom, flush } from "./support/fake-dom.mjs";

installFakeDom();
globalThis.location = { hash: "#/chat", pathname: "/admin/ui", search: "", assign() {} };
globalThis.history = { replaceState() {} };
const map = new Map();
globalThis.sessionStorage = { getItem: (k) => map.get(k) ?? null, setItem: (k, v) => map.set(k, String(v)), removeItem: (k) => map.delete(k) };

const { api } = await import("../assets/console/js/core/api.js");
const { el } = await import("../assets/console/js/core/dom.js");
const { renderChat } = await import("../assets/console/js/pages/chat/index.js");
const { turnStore } = await import("../assets/console/js/pages/chat/turn-store.js");
const { _resetForTest: resetSidebar } = await import("../assets/console/js/pages/chat/sidebar.js");

const main = el("main");
document.body.append(main);
const config = {
  aliases: { a: { connection: "r", place: "local", cwd: "/tmp/ws" } }, connections: { r: { driver: "claude.agent-sdk" } }, pools: {},
};
const test = withChatCatalog(nodeTest, api, config);
const turn = (id) => ({ id, prompt: `q${id}`, response: `a${id}`, model: "a", status: "completed" });
const detail = (...ids) => ({ title: "Kept chat", turns: ids.map(turn), turn_total: ids.length });
const bubbles = () => main.all("article").filter((node) => node.className.includes("chat-msg--assistant"));
const text = () => main.all("div").find((node) => node.className.includes("chat-messages")).textContent;
const open = () => renderChat(main, { config, rest: ["chat:kept"] });

function reset() {
  map.clear();
  turnStore._resetForTest();
  resetSidebar();
  api.sessions = async () => ({ items: [{ conversation_key: "chat:kept", title: "Kept chat", model: "a" }], total: 1 });
  api.sessionDetail = async () => detail(1);
  api.interactionEvents = async () => ({ items: [] });
  api.chatTurns = async () => ({ turns: [] });
  api.agentsSummary = async () => ({ conversations: {} });
  api.conversationAgents = async () => ({ agents: [] });
}

/** Opens the conversation, leaves it, and opens it again with the Host's answer held back. */
async function reopen(run) {
  const first = await open();
  await flush();
  first();
  let answer;
  api.sessionDetail = () => new Promise((resolve, reject) => { answer = { resolve, reject }; });
  const opening = open();
  await flush();
  let cleanup = null;
  const settle = async (how) => { how(answer); cleanup = await opening; await flush(); };
  try {
    await run(settle);
  } finally {
    if (!cleanup) await settle(({ resolve }) => resolve(detail(1)));
    cleanup();
  }
}

test("the turns are there before the Host answers, and stay the same nodes when nothing changed", async () => {
  reset();
  await reopen(async (settle) => {
    assert.match(text(), /a1/);
    assert.doesNotMatch(text(), /Loading conversation/);
    const before = bubbles()[0];
    await main.all("button").find((node) => node.className.includes("chat-rewind-action")).fire("click");
    assert.ok(!document.body.all("div").some((node) => node.attributes.role === "alertdialog"), "Rewind waits for the answer");
    await settle(({ resolve }) => resolve(detail(1)));
    assert.ok(bubbles()[0] === before);
  });
});

test("turns that came in elsewhere appear with the answer", async () => {
  reset();
  await reopen(async (settle) => {
    await settle(({ resolve }) => resolve(detail(1, 2)));
    assert.equal(bubbles().length, 2);
    assert.match(text(), /a2/);
  });
});

test("a conversation the Host no longer gives is not left on screen", async () => {
  reset();
  await reopen(async (settle) => {
    await settle(({ reject }) => reject(new Error("gone")));
    assert.match(text(), /Could not load conversation: gone/);
    assert.equal(bubbles().length, 0);
  });
});

test("the marks of background work in the list stay while a conversation loads", async () => {
  reset();
  api.agentsSummary = async () => ({ conversations: { "chat:kept": { running: 0, approvals: 0, commands: 1 } } });
  const marks = () => main.all("aside")[0].all("span").filter((node) => /command/i.test(`${node.getAttribute("aria-label")} ${node.getAttribute("title")} ${node.textContent}`)).length;
  await reopen(async () => {
    assert.ok(marks() > 0, "the mark is drawn before any poll");
  });
});
