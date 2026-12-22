// A chat draft survives leaving the page and coming back: a new chat keeps text, attachments and project; a
// conversation keeps its own text and attachments.
import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "./support/fake-dom.mjs";
import { api } from "../assets/console/js/core/api.js";
import { el } from "../assets/console/js/core/dom.js";
import { renderChat } from "../assets/console/js/pages/chat/index.js";
import { _resetForTest, loadDraft } from "../assets/console/js/pages/chat/draft-store.js";

installFakeDom();
globalThis.location = { hash: "#/chat" };
globalThis.history = { replaceState() {} };
const project = { name: "work", label: "Work", place: "host", folder: "/work", pinned: true, position: 0,
  model: "claude/sol", effort: "high", toolset: "coding", approval: "ask" };
const button = (root, text) => root.all("button").find((b) => b.textContent === text || b.getAttribute("aria-label") === text);

function mockApi() {
  api.componentsCatalog = async () => ({ places: [{ name: "host", roots: ["/"] }],
    models: [{ model_ref: "claude/sol", label: "Sol", efforts: ["high"], places: { host: { connection: "sol-login" } } }],
    toolsets: [{ name: "coding" }], presets: [{ id: "ask", label: "Ask" }] });
  api.tags = async () => ({});
  api.projects = async () => ({ projects: [project] });
  api.sessions = async () => ({ items: [{ conversation_key: "session", title: "Assigned" }] });
  api.sessionDetail = async () => ({ turns: [] });
  api.chatTurns = async () => ({ turns: [] });
  api.recentFolders = async () => ({ folders: [] });
  api.placeFolders = async () => { throw Object.assign(new Error("missing"), { status: 404 }); };
}

async function open(t, rest = []) {
  const main = el("main");
  document.body.append(main);
  const cleanup = await renderChat(main, { config: {}, rest });
  await flush();
  let closed = false;
  const close = () => { if (!closed) { closed = true; cleanup(); main.remove(); } };
  t.after(close);
  return { main, close };
}

const chip = (main, name) => main.all("button").find((b) => (b.getAttribute("aria-label") ?? "").startsWith(`${name}:`));
const textarea = (main) => main.querySelector("textarea");
async function type(main, value) {
  textarea(main).value = value;
  await textarea(main).fire("input");
}
async function attach(main, name) {
  const file = { name, size: 5, type: "text/plain", text: async () => "hello" };
  await textarea(main).fire("paste", { clipboardData: { files: [file] }, preventDefault() {} });
  await flush();
}

test("draft_text_and_attachment_survive_a_trip_to_a_conversation", async (t) => {
  _resetForTest();
  mockApi();
  const first = await open(t);
  await type(first.main, "draft prompt");
  await attach(first.main, "notes.txt");
  first.close();

  const conversation = await open(t, ["session"]);
  assert.equal(textarea(conversation.main).value, "");
  conversation.close();

  const back = await open(t);
  assert.equal(textarea(back.main).value, "draft prompt");
  assert.match(back.main.textContent, /notes\.txt/);
});

test("project_draft_and_plain_draft_are_separate", async (t) => {
  _resetForTest();
  mockApi();
  const first = await open(t);
  await type(first.main, "plain text");
  button(first.main, "New chat in Work").click();
  await flush();
  assert.equal(textarea(first.main).value, "");
  await type(first.main, "project text");
  assert.equal(loadDraft("new:work").selection.project, "work");
  assert.equal(loadDraft("new:").text, "plain text");
  first.close();

  // Coming back lands on the draft that was being written last: the project's.
  const back = await open(t);
  assert.equal(textarea(back.main).value, "project text");
  assert.match(chip(back.main, "Folder").getAttribute("aria-label"), /\/work/);
  // The sidebar's New chat returns to the plain draft.
  button(back.main, "New chat").click();
  await flush();
  assert.equal(textarea(back.main).value, "plain text");
});

test("an_empty_new_chat_leaves_no_draft", async (t) => {
  _resetForTest();
  mockApi();
  const first = await open(t);
  await type(first.main, "x");
  assert.ok(loadDraft("new:"));
  await type(first.main, "");
  assert.equal(loadDraft("new:"), null);
});

test("an_image_attachment_round_trips_with_its_data_url", async (t) => {
  _resetForTest();
  mockApi();
  globalThis.FileReader = class {
    readAsDataURL() { this.result = "data:image/png;base64,AAAA"; this.onload(); }
  };
  const first = await open(t);
  const file = { name: "pic.png", size: 4, type: "image/png" };
  await textarea(first.main).fire("paste", { clipboardData: { files: [file] }, preventDefault() {} });
  await flush();
  assert.equal(loadDraft("new:").attachments[0].dataUrl, "data:image/png;base64,AAAA");
  first.close();
  const back = await open(t);
  assert.match(back.main.textContent, /pic\.png/);
  assert.ok(back.main.all("img").some((img) => img.getAttribute("src") === "data:image/png;base64,AAAA"));
});

test("typing_before_the_catalog_loads_is_not_overwritten_by_the_draft", async (t) => {
  _resetForTest();
  mockApi();
  const first = await open(t);
  await type(first.main, "saved");
  first.close();
  let release;
  api.componentsCatalog = () => new Promise((resolve) => { release = resolve; });
  const main = el("main");
  document.body.append(main);
  const rendering = renderChat(main, { config: {}, rest: [] });
  await flush();
  await type(main, "typed early");
  mockApi();
  release(await api.componentsCatalog());
  const cleanup = await rendering;
  await flush();
  t.after(() => { cleanup(); main.remove(); });
  assert.equal(textarea(main).value, "typed early");
});

test("an_accepted_send_clears_the_draft", async (t) => {
  _resetForTest();
  mockApi();
  api.chatStream = async () => ({
    headers: new Map([["x-kotoyose-turn-id", "t-1"]]),
    body: { getReader: () => ({ read: () => new Promise(() => {}) }) },
  });
  const first = await open(t);
  await type(first.main, "send me");
  assert.equal(loadDraft("new:").text, "send me");
  await first.main.all("form").at(-1).fire("submit", { preventDefault() {} });
  await flush();
  assert.equal(loadDraft("new:"), null);
  first.close();
  assert.equal(loadDraft("new:"), null);
});

test("a_failed_send_keeps_the_draft", async (t) => {
  _resetForTest();
  mockApi();
  api.chatStream = async () => { throw new Error("offline"); };
  const first = await open(t);
  await type(first.main, "send me");
  await first.main.all("form").at(-1).fire("submit", { preventDefault() {} });
  await flush();
  first.close();
  assert.equal(loadDraft("new:")?.text, "send me");
  const back = await open(t);
  assert.equal(textarea(back.main).value, "send me");
});

test("a_conversation_keeps_its_own_draft_across_screens", async (t) => {
  _resetForTest();
  mockApi();
  const first = await open(t, ["session"]);
  await type(first.main, "reply in progress");
  await attach(first.main, "notes.txt");
  first.close();

  // Another screen in between: a new chat does not pick up the conversation's text.
  const other = await open(t);
  assert.equal(textarea(other.main).value, "");
  other.close();

  const back = await open(t, ["session"]);
  assert.equal(textarea(back.main).value, "reply in progress");
  assert.match(back.main.textContent, /notes\.txt/);
});

test("emptying_a_conversation_draft_forgets_it", async (t) => {
  _resetForTest();
  mockApi();
  const first = await open(t, ["session"]);
  await type(first.main, "x");
  assert.equal(loadDraft("conv:session").text, "x");
  await type(first.main, "");
  assert.equal(loadDraft("conv:session"), null);
});

test("a_new_chat_opened_in_place_does_not_take_the_conversations_text", async (t) => {
  _resetForTest();
  mockApi();
  const { main } = await open(t, ["session"]);
  await type(main, "reply in progress");
  button(main, "New chat in Work").click();
  await flush();
  assert.equal(textarea(main).value, "");
  assert.equal(loadDraft("conv:session").text, "reply in progress", "it waits in the conversation");
  assert.equal(loadDraft("new:work"), null);
});
