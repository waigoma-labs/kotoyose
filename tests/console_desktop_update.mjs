// The desktop app's "Update ready": the notice, Restart, and the answer to "would a restart lose anything?".
import assert from "node:assert/strict";
import { test } from "node:test";
import { flush, installFakeDom } from "./support/fake-dom.mjs";

const posted = [];
const stored = new Map();
const events = new EventTarget();
const window = {
  addEventListener: (...args) => events.addEventListener(...args),
  removeEventListener: (...args) => events.removeEventListener(...args),
};
const { document } = installFakeDom({ window });
// The guard reads dialogs and editors from the document; each test puts its own state in place.
let dialogs = [];
document.querySelectorAll = () => dialogs;
globalThis.sessionStorage = {
  get length() { return stored.size; },
  key: (index) => [...stored.keys()][index] ?? null,
  getItem: (key) => stored.get(key) ?? null,
  setItem: (key, value) => stored.set(key, String(value)),
  removeItem: (key) => stored.delete(key),
};

const { api } = await import("../assets/console/js/core/api.js");
const { el } = await import("../assets/console/js/core/dom.js");
const { updateDetail } = await import("../assets/console/js/core/desktop-bridge.js");
const { hasUnsavedWork, watchEdits } = await import("../assets/console/js/core/unsaved.js");
const { startDesktopUpdates, updateNotice } = await import("../assets/console/js/components/update-notice.js");
const { renderSidebar } = await import("../assets/console/js/components/nav.js");
const drafts = await import("../assets/console/js/pages/chat/draft-store.js");
const { readAttachments } = await import("../assets/console/js/pages/chat/attachments.js");
const { turnStore } = await import("../assets/console/js/pages/chat/turn-store.js");
await import("../assets/console/js/pages/chat/side-sync.js");

watchEdits();

/** The app says something about the update. */
const tell = (detail) => events.dispatchEvent(Object.assign(new Event("kotoyose:update"), { detail }));
const sidebar = () => renderSidebar({ current: "usage", config: {}, counts: {} });
const noticeIn = (node) => node.all("div").find((n) => n.className === "update-notice");
const textOf = (notice) => notice.all("span")[0].textContent;
const restartButton = () => updateNotice().all("button")[0];
/** The answer the page gives to a fresh question: the app's message, or none. */
function ask(check) {
  posted.length = 0;
  tell({ ready: true, check, failed: false });
  return posted.slice();
}

test("a browser gets no notice and says nothing", () => {
  startDesktopUpdates();
  assert.equal(updateNotice(), null);
  assert.equal(noticeIn(sidebar()), undefined);
  tell({ ready: true, check: 1 });
  assert.deepEqual(posted, []);
});

test("in the app window the notice stays hidden until the app speaks, so an older app changes nothing", () => {
  window.ipc = { postMessage: (text) => posted.push(JSON.parse(text)) };
  startDesktopUpdates();
  const first = noticeIn(sidebar());
  assert.equal(first.hidden, true);
  // A page drawn again carries the same notice.
  assert.equal(noticeIn(sidebar()), first);
  assert.equal(first, updateNotice());
});

test("only the app's event shape is read", () => {
  assert.deepEqual(updateDetail({ ready: true, check: 3, failed: false }), { ready: true, check: 3, failed: false });
  assert.deepEqual(updateDetail({ ready: false }), { ready: false, check: null, failed: false });
  assert.deepEqual(updateDetail({ ready: true, check: "3" }), { ready: true, check: null, failed: false });
  for (const other of [null, undefined, "x", {}, { ready: "yes" }]) assert.equal(updateDetail(other), null);
});

test("the notice follows the app and answers only a question, only with nothing to lose", () => {
  const notice = updateNotice();
  posted.length = 0;
  tell({ ready: true, check: null, failed: false });
  assert.equal(notice.hidden, false);
  assert.equal(textOf(notice), "Update ready");
  assert.deepEqual(posted, [], "not a question");
  assert.deepEqual(ask(4), [{ type: "update_idle", check: 4 }]);
  dialogs = [{ closest: () => null }];
  assert.deepEqual(ask(5), [], "a dialog is open");
  dialogs = [];
  tell({ ready: true, check: null, failed: true });
  assert.equal(textOf(notice), "Restart failed");
  tell({ ready: false, check: null, failed: false });
  assert.equal(notice.hidden, true);
  posted.length = 0;
  tell({ ready: false, check: 6, failed: false });
  assert.deepEqual(posted, [], "nothing to restart into");
});

test("a draft of a conversation that is not on screen is something to lose", () => {
  drafts.saveDraft(drafts.conversationDraftKey("a"), { text: "half a sentence" });
  assert.deepEqual(ask(1), []);
  drafts.clearDraft(drafts.conversationDraftKey("a"));
  // A changed model alone on a new chat is not text or an attachment.
  drafts.saveDraft(drafts.draftKey(null), { text: "", selection: { model: "x" } });
  assert.deepEqual(ask(2), [{ type: "update_idle", check: 2 }]);
  drafts.saveDraft(drafts.draftKey(null), { attachments: [{ kind: "text", name: "n" }] });
  assert.deepEqual(ask(3), []);
  drafts._resetForTest();
});

test("an unsent side question is something to lose", () => {
  stored.set("kotoyose.chat.sideDraft.a", "why?");
  assert.equal(hasUnsavedWork(), true);
  stored.clear();
  stored.set("kotoyose.chat.lastHash", "#/chat/a");
  assert.equal(hasUnsavedWork(), false);
});

test("a change on its way to the Host is something to lose, a read is not", async () => {
  let answer;
  globalThis.fetch = () => new Promise((resolve) => { answer = resolve; });
  const reply = () => ({ status: 200, ok: true, text: async () => "{}" });
  const read = api.config();
  assert.equal(hasUnsavedWork(), false);
  answer(reply());
  await read;
  const write = api.reloadConfig();
  assert.equal(hasUnsavedWork(), true);
  answer(reply());
  await write;
  assert.equal(hasUnsavedWork(), false);
});

test("an attachment still being read is something to lose", async () => {
  let done;
  const list = [];
  const reading = readAttachments([{ name: "a.txt", size: 1, type: "text/plain", text: () => new Promise((r) => { done = r; }) }],
    () => list, () => {});
  await flush();
  assert.equal(hasUnsavedWork(), true);
  done("a");
  await reading;
  assert.equal(hasUnsavedWork(), false);
});

test("a turn the Host has not accepted yet is something to lose; an accepted one goes on without the window", async () => {
  let respond;
  api.chatStream = () => new Promise((resolve) => { respond = resolve; });
  turnStore.start({ conversationKey: "c", body: { model: "m" }, prompt: "hi" });
  assert.equal(hasUnsavedWork(), true);
  // The Host's headers name the turn; the stream stays open while it runs.
  respond(new Response(new ReadableStream(), { headers: { "x-kotoyose-turn-id": "7" } }));
  await flush();
  assert.equal(turnStore.get("c").turnId !== null, true);
  assert.equal(hasUnsavedWork(), false);
});

test("Restart asks first only when something would be lost", async () => {
  tell({ ready: true, check: null, failed: false });
  posted.length = 0;
  await restartButton().fire("click");
  assert.deepEqual(posted, [{ type: "update_restart" }]);

  drafts.saveDraft(drafts.conversationDraftKey("a"), { text: "unsent" });
  const dialogButton = (label) => document.body.all("button").find((b) => b.textContent === label);
  for (const [label, sent] of [["Not now", []], ["Restart", [{ type: "update_restart" }]]]) {
    posted.length = 0;
    const clicked = restartButton().fire("click");
    await flush();
    assert.deepEqual(posted, [], "nothing before the answer");
    assert.equal(document.body.all("h2")[0].textContent, "Restart Kotoyose?");
    await dialogButton(label).fire("click");
    await clicked;
    assert.deepEqual(posted, sent, label);
  }
  drafts._resetForTest();
});

test("the message box of the chat counts while it holds text", async () => {
  const { renderChat } = await import("../assets/console/js/pages/chat/index.js");
  globalThis.location = { hash: "#/chat" };
  globalThis.history = { replaceState() {} };
  globalThis.localStorage = globalThis.sessionStorage;
  for (const name of ["componentsCatalog", "tags", "projects", "sessions", "chatTurns", "recentFolders", "sessionDetail"]) {
    api[name] = async () => ({ items: [], turns: [], projects: [], models: [], places: [], toolsets: [], presets: [], folders: [] });
  }
  stored.clear();
  drafts._resetForTest();
  const main = el("main");
  document.body.append(main);
  const cleanup = await renderChat(main, { config: {}, rest: [] });
  await flush();
  const box = main.querySelector("textarea");
  assert.equal(box.closest("form").getAttribute("data-unsaved"), "own");
  // Set without an input event, as a restored or returned text is: the composer answers for it.
  box.value = "typed";
  assert.equal(hasUnsavedWork(), true);
  box.value = "";
  assert.equal(hasUnsavedWork(), false);
  cleanup?.();
  main.remove();
});
