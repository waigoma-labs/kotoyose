// Opt-in focus view: the toggle keeps the composer and the running stream, and the choice follows the chat page.
import assert from "node:assert/strict";
import { test as nodeTest } from "node:test";
import { pathToFileURL } from "node:url";
import { join } from "node:path";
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

const consoleDir = join(process.cwd(), "assets/console");
const load = (mod) => import(pathToFileURL(join(consoleDir, "js", mod)));
const { api } = await load("core/api.js");
const { el } = await load("core/dom.js");
const { renderChat } = await load("pages/chat/index.js");
const { turnStore } = await load("pages/chat/turn-store.js");
const { FOCUS_MODE_KEY, readFocusMode, clearFocusUnlessChat } = await load("pages/chat/focus-mode.js");

const main = el("main");
document.body.append(main);
const html = document.documentElement;
const config = {
  aliases: { "local-claude": { connection: "r-claude", place: "local", cwd: "/tmp/ws" } },
  connections: { "r-claude": { driver: "claude.agent-sdk" } },
  pools: {},
};
const test = withChatCatalog(nodeTest, api, config);
const KEY = "chat:focus-1";

function controlledSse() {
  const encoder = new TextEncoder();
  let controller;
  const response = new Response(new ReadableStream({ start(c) { controller = c; } }), {
    status: 200, headers: { "x-kotoyose-turn-id": "t-focus" },
  });
  return {
    response,
    push: (frame, id) => controller.enqueue(encoder.encode(`id: ${id}\ndata: ${JSON.stringify(frame)}\n\n`)),
    close: () => { try { controller.close(); } catch { /* already closed */ } },
  };
}

function reset(stored) {
  globalThis.localStorage = memoryStorage();
  if (stored) globalThis.localStorage.setItem(FOCUS_MODE_KEY, stored);
  html.removeAttribute("data-chat-focus");
  globalThis.sessionStorage.clear();
  turnStore._resetForTest();
  api.sessions = async () => ({ items: [], total: 0 });
  api.sessionDetail = async () => ({ title: "Chat", turns: [] });
  api.interactionEvents = async () => ({ items: [] });
  api.chatTurns = async () => ({ turns: [] });
  api.attachTurn = async () => controlledSse().response;
  api.handoffPreview = async () => ({ handoff_turns_included: 0, handoff_turns_total: 0, preview_bytes: 0, handoff_truncated: false });
}

const button = (root, cls) => root.all("button").find((b) => b.className.split(" ").includes(cls));
const assistantTexts = (root) => root.all("article").filter((a) => a.className.includes("chat-msg--assistant"))
  .map((a) => a.textContent);

test("focus toggle keeps the textarea and the stream", async () => {
  reset();
  const stream = controlledSse();
  try {
  let streamCalls = 0;
  let key = null;
  api.chatStream = async (_body, opts) => { streamCalls += 1; key = opts.conversationKey; return stream.response; };
  let attachCalls = 0;
  api.attachTurn = async () => { attachCalls += 1; return controlledSse().response; };
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  const first = main.all("textarea")[0];
  first.value = "Count";
  await first.fire("input");
  await main.all("form").at(-1).fire("submit", { preventDefault() {} });
  await flush();
  stream.push({ object: "kotoyose.event", kind: "turn_started", turn_id: "t-focus", interaction_id: 7, conversation_key: key }, 0);
  stream.push({ choices: [{ delta: { content: "live" } }] }, 1);
  await flush();
  assert.deepEqual(assistantTexts(main).filter((t) => t.includes("live")).length, 1);

  const textarea = main.all("textarea")[0];
  textarea.value = "変換中の文字";
  textarea.selectionStart = 3;
  const toggle = button(main, "chat-focus-toggle");
  assert.equal(toggle.getAttribute("aria-pressed"), null, "the label states the action, so no pressed state");
  assert.equal(toggle.textContent, "Focus");
  assert.equal(toggle.getAttribute("title"), "Show only the conversation");
  const streamBefore = streamCalls;
  const attachBefore = attachCalls;
  await toggle.fire("click");
  assert.equal(html.getAttribute("data-chat-focus"), "");
  assert.equal(toggle.getAttribute("aria-pressed"), null);
  assert.equal(toggle.textContent, "Console");
  assert.equal(toggle.getAttribute("title"), "Back to the full console");
  assert.equal(globalThis.localStorage.getItem(FOCUS_MODE_KEY), "1");
  assert.equal(main.all("textarea")[0], textarea);
  assert.equal(textarea.value, "変換中の文字");
  assert.equal(textarea.selectionStart, 3);
  await toggle.fire("click");
  assert.equal(html.getAttribute("data-chat-focus"), null);
  assert.equal(main.all("textarea")[0], textarea);
  assert.equal(streamCalls, streamBefore);
  assert.equal(attachCalls, attachBefore);
  assert.equal(assistantTexts(main).filter((t) => t.includes("live")).length, 1, "output is not drawn twice");
  cleanup();
  } finally { stream.close(); }
});

test("focus survives navigation within chat", async () => {
  reset("1");
  const cleanup1 = await renderChat(main, { config, rest: [] });
  await flush();
  assert.equal(html.getAttribute("data-chat-focus"), "");
  cleanup1();
  assert.equal(html.getAttribute("data-chat-focus"), null, "leaving the chat page drops the attribute");
  assert.equal(readFocusMode(globalThis.localStorage), true, "the saved choice stays");
  main.replaceChildren();
  const cleanup2 = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(html.getAttribute("data-chat-focus"), "");
  assert.equal(button(main, "chat-focus-toggle").textContent, "Console");
  cleanup2();
});

test("focus defaults to off when storage throws", async () => {
  reset();
  globalThis.localStorage = { getItem() { throw new Error("denied"); }, setItem() { throw new Error("full"); } };
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  assert.equal(html.getAttribute("data-chat-focus"), null);
  await button(main, "chat-focus-toggle").fire("click");
  assert.equal(html.getAttribute("data-chat-focus"), "", "switches for this page even if saving fails");
  cleanup();
});

test("details toggle", async () => {
  reset("1");
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const stage = main.all("section").find((s) => s.className.includes("chat-stage"));
  const details = button(main, "chat-details-toggle");
  assert.equal(details.getAttribute("aria-expanded"), "false");
  const controlled = details.getAttribute("aria-controls");
  assert.ok(controlled && main.all("div").some((d) => d.getAttribute("id") === controlled), "aria-controls points at the tab list");
  assert.equal(stage.getAttribute("data-details"), null);
  await details.fire("click");
  assert.equal(stage.getAttribute("data-details"), "");
  assert.equal(details.getAttribute("aria-expanded"), "true");
  await main.all("button").find((b) => b.getAttribute("role") === "tab" && b.textContent === "Trajectory").fire("click");
  assert.equal(main.all("button").find((b) => b.getAttribute("role") === "tab" && b.getAttribute("aria-selected") === "true").textContent, "Trajectory");
  await details.fire("click");
  assert.equal(stage.getAttribute("data-details"), null);
  assert.equal(details.getAttribute("aria-expanded"), "false");
  assert.equal(main.all("button").find((b) => b.getAttribute("role") === "tab" && b.getAttribute("aria-selected") === "true").textContent, "Chat");
  cleanup();
});

const panel = (id) => main.all("div").find((d) => d.getAttribute("id") === `chat-panel-${id}`);
const savedTab = (key) => globalThis.sessionStorage.getItem(`kotoyose.chat.tab:${key}`);

test("a saved Trajectory tab does not show while focus hides the tab list", async () => {
  reset("1");
  globalThis.sessionStorage.setItem(`kotoyose.chat.tab:${KEY}`, "trajectory");
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const stage = main.all("section").find((s) => s.className.includes("chat-stage"));
  assert.equal(stage.getAttribute("data-details"), null);
  assert.equal(panel("chat").hidden, false);
  assert.equal(panel("trajectory").hidden, true);
  assert.equal(savedTab(KEY), "trajectory", "the saved tab is kept");
  await button(main, "chat-details-toggle").fire("click");
  assert.equal(panel("trajectory").hidden, false, "Details brings the saved tab back");
  cleanup();
});

test("Trajectory selected in the normal view gives way to Chat when Focus turns on", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await main.all("button").find((b) => b.getAttribute("role") === "tab" && b.textContent === "Trajectory").fire("click");
  assert.equal(panel("trajectory").hidden, false);
  await button(main, "chat-focus-toggle").fire("click");
  assert.equal(panel("chat").hidden, false);
  assert.equal(panel("trajectory").hidden, true);
  assert.equal(savedTab(KEY), "trajectory");
  await button(main, "chat-focus-toggle").fire("click");
  assert.equal(panel("trajectory").hidden, false, "leaving focus restores the tab");
  cleanup();
});

test("navigating to another page clears focus at once", () => {
  html.setAttribute("data-chat-focus", "");
  clearFocusUnlessChat("chat");
  assert.equal(html.getAttribute("data-chat-focus"), "");
  clearFocusUnlessChat("dashboard");
  assert.equal(html.getAttribute("data-chat-focus"), null);
});
