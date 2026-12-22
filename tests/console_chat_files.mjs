// File attachments in Chat: the chunked upload against a fake `/admin/files`, the cards in the composer, and what a
// send, a queued message, a conversation switch, a place change and a rewind do with them.
import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "./support/fake-dom.mjs";
import { fakeFile, fakeFileServer } from "./support/fake-file-server.mjs";

installFakeDom();
globalThis.location = { hash: "#/chat", pathname: "/admin/ui", search: "", assign() {} };
globalThis.history = { replaceState() {} };

const { api, ApiError } = await import("../assets/console/js/core/api.js");
const { el } = await import("../assets/console/js/core/dom.js");
const { renderChat } = await import("../assets/console/js/pages/chat/index.js");
const { turnStore } = await import("../assets/console/js/pages/chat/turn-store.js");
const drafts = await import("../assets/console/js/pages/chat/draft-store.js");
const uploads = await import("../assets/console/js/pages/chat/file-uploads.js");
const { rewindDraft } = await import("../assets/console/js/pages/chat/rewind-model.js");

const settle = async (rounds = 20) => { for (let i = 0; i < rounds; i += 1) await flush(); };
const sleeps = [];

function setup({ chunkBytes, machine } = {}) {
  turnStore._resetForTest();
  drafts._resetForTest();
  sleeps.length = 0;
  uploads._resetForTest({ sleep: async (ms) => { sleeps.push(ms); await flush(); } });
  const server = fakeFileServer({ chunkBytes, machine });
  globalThis.fetch = server.fetch;
  return server;
}

const HOST = { body: { place: "local" }, machine: "host" };

async function upload(content = "0123456789", target = HOST) {
  const item = uploads.createUpload(fakeFile("assets.zip", content), target);
  await settle();
  return item;
}

// ---- the upload itself ----

test("a file goes up in chunks of the size the Host asked for, as raw bytes with the console header", async () => {
  const server = setup();
  const item = await upload();
  assert.equal(item.state.phase, "ready");
  assert.deepEqual(JSON.parse(server.routes("create")[0].body), { name: "assets.zip", size: 10, place: "local" });
  const chunks = server.routes("chunk");
  assert.deepEqual(chunks.map((call) => call.offset), ["0", "4", "8"]);
  assert.equal(chunks[0].headers["Content-Type"], "application/octet-stream");
  assert.equal(chunks[0].headers["X-Kotoyose-Admin"], "1");
  assert.equal(server.files.get(item.state.id).chunks.join(""), "0123456789");
  assert.equal(server.routes("complete").length, 1);
});

test("429 waits, longer each time, and sends the same request again", async () => {
  const server = setup();
  const busy = { status: 429, body: { detail: "Too many uploads are running." } };
  server.fail("create", busy);
  server.fail("chunk", busy);
  server.fail("chunk", busy);
  const item = await upload();
  assert.equal(item.state.phase, "ready");
  assert.deepEqual(sleeps, [1000, 1000, 2000]);
  assert.equal(server.files.size, 1);
});

test("409 resumes from the position the Host reports", async () => {
  const server = setup();
  // The Host already has the first chunk (its answer was lost).
  server.fail("chunk", { status: 409, body: { detail: "The upload position does not match.", received: 4 }, apply: 4 });
  const item = await upload();
  assert.equal(item.state.phase, "ready");
  assert.deepEqual(server.routes("chunk").map((call) => call.offset), ["0", "4", "8"]);
});

test("a lost connection asks the Host where it is and continues from there", async () => {
  const server = setup();
  server.fail("chunk", { network: true });
  const item = await upload();
  assert.equal(item.state.phase, "ready");
  assert.equal(server.routes("status").length, 1);
  assert.deepEqual(sleeps, [1000]);
});

test("after the retries run out the card fails, and Retry resumes without sending the received part again", async () => {
  const server = setup();
  const release = server.hold("chunk");
  const item = uploads.createUpload(fakeFile("assets.zip", "0123456789"), HOST);
  await settle(2);
  for (let i = 0; i < 4; i += 1) server.fail("chunk", { network: true });
  release();
  await settle(40);
  assert.equal(item.state.phase, "failed");
  assert.equal(item.state.failure.kind, "retry");
  server.files.get(item.state.id).received = 4;
  const before = server.routes("chunk").length;
  uploads.retryUpload(item, HOST);
  await settle();
  assert.equal(item.state.phase, "ready");
  assert.equal(server.routes("chunk")[before].offset, "4");
});

test("404 is 'attach again': the same File is uploaded anew", async () => {
  const server = setup();
  server.fail("chunk", { status: 404, body: { detail: "gone" } });
  const item = await upload();
  assert.equal(item.state.failure.kind, "gone");
  const first = item.state.id;
  uploads.reattachUpload(item, HOST);
  await settle();
  assert.equal(item.state.phase, "ready");
  assert.notEqual(item.state.id, first);
});

test("413 without a JSON detail points at the proxy; with one it says what the Host said", async () => {
  const server = setup();
  server.fail("chunk", { status: 413, body: "<html>413 Request Entity Too Large</html>" });
  const proxy = await upload();
  assert.match(proxy.state.failure.message, /proxy .*413/);
  server.fail("create", { status: 413, body: { detail: "This file is larger than the limit." } });
  const host = await upload();
  assert.equal(host.state.failure.message, "This file is larger than the limit.");
});

test("a Child place shows the Host's refusal as it is", async () => {
  const server = setup();
  const detail = "Attaching files for a Child is not supported yet. Choose a place on the Host.";
  server.fail("create", { status: 422, body: { detail } });
  const item = await upload("x", { body: { place: "win" }, machine: "child:win" });
  assert.equal(item.state.failure.message, detail);
});

test("at most three uploads run at once; the rest wait for a slot", async () => {
  const server = setup();
  const release = server.hold("chunk");
  const items = [1, 2, 3, 4, 5].map((i) => uploads.createUpload(fakeFile(`f${i}`, "data"), HOST));
  await settle();
  assert.equal(server.files.size, 3);
  assert.deepEqual(items.map((item) => item.state.waiting), [false, false, false, true, true]);
  release();
  await settle(40);
  assert.deepEqual(items.map((item) => item.state.phase), Array(5).fill("ready"));
});

test("cancel deletes what the Host holds, also when the create answer was still on its way", async () => {
  const server = setup();
  const releaseChunk = server.hold("chunk");
  const item = uploads.createUpload(fakeFile("a", "0123456789"), HOST);
  await settle();
  uploads.discardUpload(item);
  await settle();
  releaseChunk();
  await settle();
  assert.equal(server.files.size, 0);
  assert.equal(server.routes("complete").length, 0);

  const releaseCreate = server.hold("create");
  const early = uploads.createUpload(fakeFile("b", "data"), HOST);
  await settle(2);
  uploads.discardUpload(early);
  releaseCreate();
  await settle();
  assert.equal(server.files.size, 0, "the id that arrived late is deleted too");
});

test("a file a message has taken is never deleted", async () => {
  const server = setup();
  const item = await upload();
  item.sent = true;
  uploads.discardUpload(item);
  await settle();
  assert.equal(server.routes("delete").length, 0);
});

// ---- the chat page ----

const connection = (name, extra = {}) => ({
  name, driver: "claude", uses_workspace: true, data_policy: "no_training", places: ["local", "win"], ...extra,
});
const catalog = () => ({
  places: [{ name: "local", on: "host", cwd: "/work", roots: ["/"] }, { name: "win", on: "child:win", roots: ["/"] }],
  models: [
    { model_ref: "claude/sonnet", label: "Sonnet", provider: "claude", connections: [connection("sub")],
      places: { local: { connection: "sub" }, win: { connection: "sub" } } },
    { model_ref: "openai/gpt", label: "GPT", provider: "openai",
      connections: [connection("key", { driver: "openai", uses_workspace: false })],
      places: { local: { connection: "key" }, win: { connection: "key" } } },
  ],
  aliases: [["here", "local"], ["there", "win"]].map(([name, placement]) => ({
    name, placement, model_ref: "claude/sonnet", driver: "claude", uses_workspace: true, data_policy: "no_training",
  })),
  combos: [], toolsets: [], presets: [{ id: "read-only", label: "Read only" }], default_preset: "read-only",
});

function mockApi({ settings = { model: "claude/sonnet", place: "local" } } = {}) {
  const calls = { stream: [], queue: [], steer: [] };
  api.componentsCatalog = async () => catalog();
  api.tags = async () => ({});
  api.projects = async () => ({ projects: [] });
  api.sessions = async () => ({ items: [], total: 0 });
  api.sessionDetail = async () => ({ turns: [], settings });
  api.chatTurns = async () => ({ turns: [] });
  api.chatQueue = async () => ({ items: [], held: null, idle: true });
  api.recentFolders = async () => ({ folders: [] });
  api.placeFolders = async () => { throw new ApiError(404, "missing"); };
  api.putSessionSettings = async () => ({});
  api.handoffPreview = async () => ({ handoff_turns_included: 0, handoff_turns_total: 0, preview_bytes: 0 });
  api.chatStream = async (body, options) => {
    calls.stream.push({ body, options });
    if (calls.fail) throw calls.fail;
    return new Promise(() => {});
  };
  api.enqueueChatMessage = async (key, content, queued, files) => {
    calls.queue.push({ key, content, files });
    if (calls.queueFail) throw calls.queueFail;
    return { queue: { items: [], held: null, idle: false }, flushed: false };
  };
  api.steerChatTurn = async (...args) => {
    calls.steer.push(args);
    return { handled: "steered", confirmed: true };
  };
  return calls;
}

async function open(t, rest = []) {
  const main = el("main");
  document.body.append(main);
  const cleanup = await renderChat(main, { config: {}, rest });
  await settle();
  let closed = false;
  const close = () => {
    if (closed) return;
    closed = true;
    cleanup();
    main.remove();
  };
  t.after(close);
  return { main, close };
}

const textarea = (main) => main.querySelector("textarea");
const byClass = (main, tag, name) => main.all(tag).filter((node) => String(node.className).split(" ").includes(name));
const cards = (main) => byClass(main, "span", "chat-attach-file");
const sendButton = (main) => byClass(main, "button", "chat-send-btn")[0];
const action = (card) => byClass(card, "button", "chat-attach-action")[0];
const removeButton = (card) => byClass(card, "button", "chat-attach-remove")[0];
const list = (main) => byClass(main, "div", "chat-attachments")[0];

async function paste(main, ...files) {
  await textarea(main).fire("paste", { clipboardData: { files }, preventDefault() {} });
  await settle();
}
async function type(main, value) {
  textarea(main).value = value;
  await textarea(main).fire("input");
}
async function send(main) {
  await main.all("form").at(-1).fire("submit", { preventDefault() {} });
  await settle();
}
async function chooseModel(main, label) {
  const chip = main.all("button").find((b) => (b.getAttribute("aria-label") ?? "").startsWith("Model:"));
  await chip.fire("click");
  const row = main.all("button").find((b) => b.getAttribute("role") === "radio" && b.textContent.startsWith(label));
  await row.fire("click");
  await settle();
}

const BINARY = "PK\u0000\u0003data";
const zip = (name = "assets.zip") => fakeFile(name, BINARY, "application/zip");

test("binary and oversized files become file cards; small text stays an inline attachment", async (t) => {
  const server = setup();
  mockApi();
  const { main } = await open(t);
  await paste(main, fakeFile("notes.txt", "hello", "text/plain"), zip(), fakeFile("big.log", "a".repeat(256 * 1024 + 1)));
  assert.equal(cards(main).length, 2);
  assert.match(cards(main)[0].textContent, /assets\.zip/);
  assert.match(cards(main)[1].textContent, /big\.log/);
  assert.match(list(main).textContent, /notes\.txt/);
  assert.equal(server.routes("create").length, 2);
});

test("Send waits for the upload, then carries the ids in `files` with no block of its own", async (t) => {
  const server = setup();
  const calls = mockApi();
  const { main } = await open(t);
  const release = server.hold("chunk");
  await type(main, "build this");
  await paste(main, zip());
  assert.equal(sendButton(main).disabled, true);
  assert.match(cards(main)[0].textContent, /Uploading 0%/);
  assert.equal(removeButton(cards(main)[0]).getAttribute("aria-label"), "Cancel upload of assets.zip");
  await send(main);
  assert.equal(calls.stream.length, 0);
  release();
  await settle(40);
  assert.equal(sendButton(main).disabled, false);
  assert.doesNotMatch(cards(main)[0].textContent, /Uploading/);
  await send(main);
  const { body } = calls.stream[0];
  assert.deepEqual(body.files, [[...server.files.keys()][0]]);
  assert.equal(body.messages[0].content, "build this");
  assert.equal(cards(main).length, 0);
  assert.equal(server.routes("delete").length, 0);
});

test("a send without files has no `files` field", async (t) => {
  setup();
  const calls = mockApi();
  const { main } = await open(t);
  await type(main, "hi");
  await send(main);
  assert.equal("files" in calls.stream[0].body, false);
});

test("cancelling a card removes it and deletes the upload", async (t) => {
  const server = setup();
  mockApi();
  const { main } = await open(t);
  await paste(main, zip());
  await removeButton(cards(main)[0]).fire("click");
  await settle();
  assert.equal(cards(main).length, 0);
  assert.equal(server.files.size, 0);
});

test("a refused send puts the card and the text back, and it can be sent again", async (t) => {
  const server = setup();
  const calls = mockApi();
  const { main } = await open(t);
  await type(main, "build this");
  await paste(main, zip());
  calls.fail = new ApiError(422, "This model cannot read files.");
  await send(main);
  await settle();
  assert.equal(cards(main).length, 1);
  assert.equal(textarea(main).value, "build this");
  assert.equal(server.files.size, 1, "nothing was deleted");
  calls.fail = null;
  await send(main);
  assert.deepEqual(calls.stream[1].body.files, calls.stream[0].body.files);
});

test("a send refused because the upload is gone asks to attach again", async (t) => {
  const server = setup();
  const calls = mockApi();
  const { main } = await open(t);
  await paste(main, zip());
  server.files.clear();
  calls.fail = new ApiError(422, "That file is gone.");
  await send(main);
  await settle();
  assert.match(cards(main)[0].textContent, /Attach again/);
  assert.equal(sendButton(main).disabled, true);
  await action(cards(main)[0]).fire("click");
  await settle();
  assert.equal(server.files.size, 1);
  assert.equal(sendButton(main).disabled, false);
});

test("leaving the conversation during the upload keeps the file on that conversation only", async (t) => {
  const server = setup();
  mockApi();
  const first = await open(t, ["chat:one"]);
  const release = server.hold("chunk");
  await paste(first.main, zip());
  first.close();
  const second = await open(t, ["chat:two"]);
  assert.equal(cards(second.main).length, 0);
  release();
  await settle(40);
  assert.equal(cards(second.main).length, 0);
  second.close();
  const back = await open(t, ["chat:one"]);
  assert.equal(cards(back.main).length, 1);
  assert.equal(sendButton(back.main).disabled, false, "the upload finished while away");
});

test("a file still being read when the conversation changes is added to where it was attached", async (t) => {
  setup();
  mockApi();
  const first = await open(t, ["chat:one"]);
  let read;
  const slow = Object.assign(zip("slow.bin"), { text: () => new Promise((resolve) => { read = resolve; }) });
  await textarea(first.main).fire("paste", { clipboardData: { files: [slow] }, preventDefault() {} });
  first.close();
  const second = await open(t, ["chat:two"]);
  read(BINARY);
  await settle();
  assert.equal(cards(second.main).length, 0);
  assert.equal(drafts.loadDraft("conv:chat:two"), null);
  assert.equal(drafts.loadDraft("conv:chat:one").attachments[0].name, "slow.bin");
});

test("a send that fails after the page was left goes back to that conversation's draft", async (t) => {
  setup();
  const calls = mockApi();
  let refuse;
  api.chatStream = async (body) => {
    calls.stream.push({ body });
    return new Promise((_resolve, reject) => { refuse = reject; });
  };
  const first = await open(t, ["chat:one"]);
  await type(first.main, "build");
  await paste(first.main, zip());
  await send(first.main);
  first.close();
  refuse(new ApiError(503, "The Host is restarting."));
  await settle();
  const stored = drafts.loadDraft("conv:chat:one");
  assert.equal(stored.text, "build");
  assert.equal(stored.attachments[0].name, "assets.zip");
});

test("moving to another machine asks to attach again; moving back makes the card usable", async (t) => {
  const server = setup();
  mockApi();
  const { main } = await open(t);
  await chooseModel(main, "here");
  await paste(main, zip());
  assert.deepEqual(JSON.parse(server.routes("create")[0].body), { name: "assets.zip", size: BINARY.length, alias: "here" });
  await chooseModel(main, "there");
  assert.match(cards(main)[0].textContent, /another machine/);
  assert.equal(action(cards(main)[0]).hidden, false);
  assert.equal(sendButton(main).disabled, true);
  await chooseModel(main, "here");
  assert.doesNotMatch(cards(main)[0].textContent, /another machine/);
  assert.equal(sendButton(main).disabled, false);
  assert.equal(server.routes("delete").length, 0, "switching alone removes nothing");
});

test("a model that cannot read files says so under the cards and blocks Send", async (t) => {
  setup();
  const calls = mockApi();
  const { main } = await open(t);
  await type(main, "read it");
  await paste(main, zip());
  await chooseModel(main, "GPT");
  assert.match(list(main).textContent, /This model cannot read files/);
  assert.equal(sendButton(main).disabled, true);
  await send(main);
  assert.equal(calls.stream.length, 0);
  await chooseModel(main, "Sonnet");
  assert.doesNotMatch(list(main).textContent, /cannot read files/);
  assert.equal(sendButton(main).disabled, false);
});

test("no more than ten files go into one message", async (t) => {
  setup();
  mockApi();
  const { main } = await open(t);
  await paste(main, ...Array.from({ length: 11 }, (_, i) => zip(`f${i}.zip`)));
  assert.equal(cards(main).length, 10);
  assert.match(main.textContent, /up to 10 files per message/);
});

test("while a turn runs a message with a file is queued, never steered", async (t) => {
  const server = setup();
  const calls = mockApi();
  api.chatStream = async (body, options) => {
    calls.stream.push({ body, options });
    return { headers: new Map([["x-kotoyose-turn-id", "turn-1"]]), body: { getReader: () => ({ read: () => new Promise(() => {}) }) } };
  };
  const { main } = await open(t);
  await type(main, "first");
  await send(main);
  await type(main, "and this file");
  await paste(main, zip());
  assert.equal(sendButton(main).getAttribute("aria-label"), "Queue");
  await send(main);
  assert.equal(calls.steer.length, 0);
  assert.deepEqual(calls.queue[0].files, [[...server.files.keys()][0]]);
  assert.equal(calls.queue[0].content, "and this file");
  assert.equal(cards(main).length, 0);
  assert.equal(server.routes("delete").length, 0);
});

test("a refused queued message keeps its card", async (t) => {
  setup();
  const calls = mockApi();
  api.chatStream = async () => (
    { headers: new Map([["x-kotoyose-turn-id", "turn-2"]]), body: { getReader: () => ({ read: () => new Promise(() => {}) }) } });
  const { main } = await open(t);
  await type(main, "first");
  await send(main);
  await paste(main, zip());
  calls.queueFail = new ApiError(422, "Not here.");
  await send(main);
  assert.equal(cards(main).length, 1);
  assert.match(main.textContent, /Not here\./);
});

// ---- rewind ----

const block = (id, name, machine = "host") => `<attached_file name="${name}">
This file was saved on the machine that runs this turn. Its contents are not included here; read it from disk.
id: ${id}
path: /home/u/.local/share/kotoyose/inbox/${id}/${name}
machine: ${machine}
size: 12939421 bytes
sha256: 9f2a
When you produce a file the user should download, link it as a Markdown file:// URL of its absolute path (percent-encode spaces).
</attached_file>`;
const ID = "1c0e1c0e-1c0e-4c0e-8c0e-1c0e1c0e1c0e";

test("rewind turns the stored file blocks back into cards and takes them out of the text", () => {
  const prompt = `${block(ID, "assets.zip", 'child "win"')}\n\nbuild this`;
  const draft = rewindDraft({ source: "s", turns: [{ id: 1, prompt }] }, { id: 1, prompt });
  assert.equal(draft.text, "build this");
  assert.equal(draft.attachmentsMissing, false);
  const [item] = draft.attachments;
  assert.deepEqual([item.name, item.size, item.upload.state.id, item.upload.state.machine], ["assets.zip", 12939421, ID, "child:win"]);
});

test("rewind of a turn picked up after a reload (no attachment list) still keeps its files", () => {
  const prompt = `${block(ID, "a.zip")}\n\ngo`;
  const turn = { id: 1, prompt, attachments: [] };
  assert.equal(rewindDraft({ source: "s", turns: [turn] }, turn).attachments[0].name, "a.zip");
});

test("rewind leaves a text attachment (and the warning) as before", () => {
  const prompt = `<attached_file name="notes.txt">\nid: ${ID}\n</attached_file>\n\nread`;
  const draft = rewindDraft({ source: "s", turns: [{ id: 1, prompt }] }, { id: 1, prompt });
  assert.equal(draft.text, prompt);
  assert.equal(draft.attachmentsMissing, true);
  assert.deepEqual(draft.attachments, []);
});

test("a rewound file that expired on the Host asks to be attached again", async (t) => {
  setup();
  mockApi();
  const prompt = `${block(ID, "old.zip")}\n\ngo`;
  api.sessionDetail = async () => ({
    turns: [{ id: 1, prompt, response: "ok", status: "completed", model: "claude/sonnet" }],
    settings: { model: "claude/sonnet", place: "local" },
  });
  const { main } = await open(t, ["chat:old"]);
  const rewind = byClass(main, "button", "chat-rewind-action")[0];
  const clicked = rewind.fire("click");
  await settle();
  const confirm = document.body.all("button").find((b) => b.textContent === "Rewind");
  await confirm.fire("click");
  await clicked;
  await settle();
  assert.equal(textarea(main).value, "go");
  assert.match(cards(main)[0].textContent, /old\.zip/);
  assert.match(cards(main)[0].textContent, /no longer available/);
  assert.equal(action(cards(main)[0]).hidden, true, "there is no local copy to send again");
  assert.equal(sendButton(main).disabled, true);
});
