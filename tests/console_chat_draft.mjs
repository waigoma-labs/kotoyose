// A new chat's draft (text, attachments, project) survives leaving the page and coming back.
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
  const close = () => { cleanup(); main.remove(); };
  t.after(close);
  return { main, close };
}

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
  assert.match(back.main.textContent, /Work/);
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

test("sending_clears_the_draft", async (t) => {
  _resetForTest();
  mockApi();
  api.chatStream = async () => { throw new Error("offline"); };
  const first = await open(t);
  await type(first.main, "send me");
  assert.equal(loadDraft("new:").text, "send me");
  await first.main.all("form").at(-1).fire("submit", { preventDefault() {} });
  await flush();
  assert.equal(loadDraft("new:"), null);
  first.close();
  assert.equal(loadDraft("new:"), null);
});
