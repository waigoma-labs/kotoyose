// The direct transfer from the desktop app (D3): a fake `chrome.webview`, a fake `/admin/files`, and what the upload
// does when the app copies the file, refuses, goes quiet, or the Child does not take what was placed.
import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "./support/fake-dom.mjs";
import { fakeDesktopApp } from "./support/fake-desktop-app.mjs";
import { fakeFile, fakeFileServer } from "./support/fake-file-server.mjs";

installFakeDom();

const uploads = await import("../assets/console/js/pages/chat/file-uploads.js");
const chips = await import("../assets/console/js/pages/chat/file-attachments.js");
const { VIA_HOST_TEXT, VIA_HOST_TITLE } = await import("../assets/console/js/pages/chat/file-attachment-model.js");
const { canPlaceFiles, placedDetail } = await import("../assets/console/js/core/desktop-bridge.js");

const settle = async (rounds = 20) => { for (let i = 0; i < rounds; i += 1) await flush(); };
const SHA = "a".repeat(64);
const WIN = { body: { place: "win" }, machine: "child:win" };
const CONTENT = "0123456789";

/** Timers wait until the test lets them run out. */
function setup(t, { adopt = true, files = true, app: present = true, machine = "child:win" } = {}) {
  let waiting = [];
  const timers = [];
  uploads._resetForTest({
    sleep: (ms, signal) => new Promise((resolve) => {
      const timer = { ms, resolve, signal };
      waiting.push(timer);
      timers.push(timer);
      signal?.addEventListener("abort", resolve, { once: true });
    }),
  });
  const server = fakeFileServer({ machine, adopt });
  globalThis.fetch = server.fetch;
  const app = present ? fakeDesktopApp({ files }) : null;
  if (app) t.after(app.remove);
  t.after(() => uploads._resetForTest());
  /** Lets the live timers of `ms` run out. */
  const expire = async (ms) => {
    const due = waiting.filter((timer) => timer.ms === ms && !timer.signal?.aborted);
    waiting = waiting.filter((timer) => !due.includes(timer));
    due.forEach((timer) => timer.resolve());
    await settle();
    return due.length;
  };
  return { server, app, expire, timers };
}

/** An upload that records every phase its card went through. */
async function start(content = CONTENT, target = WIN) {
  const source = fakeFile("assets.zip", content);
  const phases = [];
  const stop = uploads.subscribeUploads((upload) => phases.push(upload.state.phase));
  const upload = uploads.createUpload(source, target);
  await settle();
  return { upload, source, phases, stop };
}

const bodies = (server) => server.routes("create").map((call) => JSON.parse(call.body));
const only = (server) => {
  assert.equal(server.files.size, 1, "exactly one row is left");
  return [...server.files.entries()][0];
};

/** The file went again through the Host: one row, not direct, holding the whole content, and no failure was shown. */
async function viaHost({ server, app, expire }, { upload, phases }) {
  await settle();
  assert.deepEqual(bodies(server).map((body) => body.direct), [true, undefined]);
  const [id, file] = only(server);
  assert.equal(upload.state.id, id);
  assert.equal(file.direct, false);
  assert.equal(file.chunks.join(""), CONTENT);
  assert.equal(app.posted.length, 1, "the app is not asked again");
  assert.equal(app.listeners.length, 0);
  assert.equal(phases.includes("failed"), false);
  file.state = "ready";
  await expire(1000);
  await expire(5000);
  assert.equal(upload.state.phase, "ready");
}

test("the app places the file: no chunks, the progress is the card's, and complete carries its size and hash", async (t) => {
  const { server, app, expire } = setup(t);
  const { upload, source } = await start();
  assert.deepEqual(bodies(server), [{ name: "assets.zip", size: 10, place: "win", direct: true }]);
  const id = app.id;
  assert.deepEqual(app.posted[0].message, { type: "place_file", id });
  assert.equal(app.posted[0].objects.length, 1);
  assert.equal(app.posted[0].objects[0], source, "the File itself, never a path");
  await app.emit({ id, copied: 4, size: 10 });
  assert.deepEqual([upload.state.phase, upload.state.sent], ["uploading", 4]);
  await app.emit({ id, ok: true, size: 10, sha256: SHA });
  assert.deepEqual(only(server)[1].adopted, { size: 10, sha256: SHA });
  assert.equal(server.routes("chunk").length, 0);
  assert.equal(upload.state.phase, "delivering");
  assert.equal(app.listeners.length, 0);
  only(server)[1].state = "ready";
  await expire(1000);
  await expire(5000);
  assert.equal(upload.state.phase, "ready");
  assert.equal(server.routes("delete").length, 0);
  assert.deepEqual(app.ipc, []);
});

for (const [why, options, target] of [
  ["an ordinary browser", { app: false }, WIN],
  ["an app without the feature", { files: false }, WIN],
  ["a Host place", { machine: "host" }, { body: { place: "local" }, machine: "host" }],
  ["a machine the page does not know", {}, { body: { alias: "there" }, machine: null }],
]) {
  test(`with ${why} the upload is as before`, async (t) => {
    const { server, app } = setup(t, options);
    const { upload } = await start(CONTENT, target);
    await settle();
    assert.deepEqual(bodies(server), [{ name: "assets.zip", size: 10, ...target.body }]);
    assert.equal(only(server)[1].chunks.join(""), CONTENT);
    assert.equal(server.routes("complete")[0].body, undefined);
    assert.equal(app?.posted.length ?? 0, 0);
    assert.equal(upload.direct, false);
  });
}

test("a page whose webview cannot pass files does not ask for a direct transfer", (t) => {
  const { app } = setup(t);
  assert.equal(canPlaceFiles(), true);
  delete window.chrome.webview.postMessageWithAdditionalObjects;
  assert.equal(canPlaceFiles(), false);
  assert.equal(app.posted.length, 0);
});

test("a Host that answers direct: false gets the chunks on the same row", async (t) => {
  const { server, app } = setup(t, { adopt: false });
  await start();
  await settle();
  assert.equal(server.routes("create").length, 1);
  assert.equal(only(server)[1].chunks.join(""), CONTENT);
  assert.equal(app.posted.length, 0);
});

for (const reason of ["not_here", "no_file", "unreadable", "disk", "busy", "cancelled", "failed"]) {
  test(`the app's ${reason} sends the same File through the Host`, async (t) => {
    const world = setup(t);
    const started = await start();
    await world.app.emit({ id: world.app.id, ok: false, reason });
    await viaHost(world, started);
    assert.deepEqual(world.app.ipc, [], "the app has already stopped");
  });
}

test("a webview that refuses the object sends it through the Host", async (t) => {
  const world = setup(t);
  world.app.broken = true;
  const started = await start();
  await settle();
  assert.deepEqual(bodies(world.server).map((body) => body.direct), [true, undefined]);
  assert.equal(only(world.server)[1].chunks.join(""), CONTENT);
  assert.equal(world.app.listeners.length, 0);
  assert.equal(started.phases.includes("failed"), false);
});

test("five seconds without an answer: the copy is cancelled and the File goes through the Host", async (t) => {
  const world = setup(t);
  const started = await start();
  const id = world.app.id;
  assert.equal(await world.expire(5000), 1);
  await viaHost(world, started);
  assert.deepEqual(world.app.ipc, [{ type: "place_file_cancel", id }]);
  assert.equal(world.server.routes("delete")[0].id, id);
});

test("progress keeps the wait going; progress that stands still does not", async (t) => {
  const world = setup(t);
  const started = await start();
  const id = world.app.id;
  const waits = () => world.timers.filter((timer) => timer.ms === 5000);
  const live = () => waits().map((timer) => !timer.signal.aborted);
  await world.app.emit({ id, copied: 0, size: 10 });
  await world.app.emit({ id, copied: 3, size: 10 });
  await world.app.emit({ id, copied: 6, size: 10 });
  assert.equal(started.upload.state.sent, 6);
  // One wait per step forward, and the older ones are dropped: they must not end the copy.
  assert.deepEqual(live(), [false, false, false, true]);
  await world.app.emit({ id, copied: 6, size: 10 });
  await world.app.emit({ id, copied: 2, size: 10 });
  assert.equal(waits().length, 4, "standing still does not start the wait again");
  assert.equal(world.server.routes("delete").length, 0);
  assert.equal(await world.expire(5000), 1);
  await viaHost(world, started);
  assert.deepEqual(world.app.ipc, [{ type: "place_file_cancel", id }]);
});

test("a size that is not the File's ends the copy", async (t) => {
  const world = setup(t);
  const started = await start();
  const id = world.app.id;
  await world.app.emit({ id, ok: true, size: 9, sha256: SHA });
  await viaHost(world, started);
  assert.equal(world.server.routes("complete").length, 1, "only the Host upload is completed");
});

test("a complete that does not get through drops the row and goes through the Host", async (t) => {
  const world = setup(t);
  world.server.fail("complete", { network: true });
  const started = await start();
  await world.app.emit({ id: world.app.id, ok: true, size: 10, sha256: SHA });
  await viaHost(world, started);
});

for (const [what, happens] of [
  ["the Child does not take it", (server) => Object.assign(only(server)[1], { state: "failed", failure: { reason: "gone", message: "No." } })],
  ["the row is gone", (server) => server.files.clear()],
]) {
  test(`after complete, when ${what}, the File goes through the Host without showing a failure`, async (t) => {
    const world = setup(t);
    const started = await start();
    const direct = world.app.id;
    await world.app.emit({ id: direct, ok: true, size: 10, sha256: SHA });
    happens(world.server);
    await world.expire(1000);
    await world.expire(5000);
    await viaHost(world, started);
    assert.equal(world.server.routes("deliver").length, 0);
  });
}

test("a placed file the Host later reports lost is sent again, but not once a message has taken it", async (t) => {
  const world = setup(t);
  const { upload } = await start();
  await world.app.emit({ id: world.app.id, ok: true, size: 10, sha256: SHA });
  const [id, row] = only(world.server);
  Object.assign(row, { state: "failed", failure: { reason: "gone", message: "win no longer has this file. Attach it again." } });
  upload.sent = true;
  await uploads.verifyUpload(upload);
  await settle();
  assert.deepEqual([upload.state.id, upload.state.phase, upload.state.failure.kind], [id, "failed", "gone"]);
  assert.equal(world.server.routes("delete").length, 0);
  upload.sent = false;
  await uploads.verifyUpload(upload);
  await settle();
  assert.equal(upload.direct, false);
  assert.notEqual(upload.state.id, id);
  assert.equal(only(world.server)[1].chunks.join(""), CONTENT);
});

test("cancel during the copy stops the app, deletes the row and sends nothing again", async (t) => {
  const { server, app, expire } = setup(t);
  const { upload } = await start();
  const id = app.id;
  uploads.discardUpload(upload);
  await settle();
  await app.emit({ id, ok: true, size: 10, sha256: SHA });
  await expire(5000);
  assert.deepEqual(app.ipc, [{ type: "place_file_cancel", id }]);
  assert.equal(app.listeners.length, 0);
  assert.equal(server.files.size, 0);
  assert.equal(server.routes("create").length, 1);
  assert.equal(server.routes("complete").length, 0);
});

test("cancel while complete is on its way does not start a Host upload", async (t) => {
  const { server, app } = setup(t);
  const { upload } = await start();
  const release = server.hold("complete");
  await app.emit({ id: app.id, ok: true, size: 10, sha256: SHA });
  uploads.discardUpload(upload);
  await settle();
  release();
  await settle();
  assert.equal(server.routes("create").length, 1);
  assert.equal(server.files.size, 0);
});

test("only this attempt's events count, and only in the shapes the app is known to send", async (t) => {
  const { server, app } = setup(t);
  const { upload } = await start();
  const id = app.id;
  const other = "00000000-0000-4000-8000-999999999999";
  for (const detail of [
    { id: other, ok: true, size: 10, sha256: SHA }, { id: other, ok: false, reason: "disk" }, { id: other, copied: 5, size: 10 },
    null, "done", {}, { id }, { id, ok: "true", size: 10, sha256: SHA }, { id, ok: true, size: 10 },
    { id, ok: true, size: 10, sha256: "xyz" }, { id, ok: true, size: "10", sha256: SHA }, { id, ok: false },
    { id, ok: false, reason: "path C:\\secret" }, { id, copied: -1, size: 10 }, { id, copied: 11, size: 10 },
    { id, copied: 1.5, size: 10 }, { id, copied: 5 },
  ]) await app.emit(detail);
  assert.deepEqual([upload.state.id, upload.state.phase, upload.state.sent], [id, "uploading", 0]);
  assert.equal(server.routes("complete").length, 0);
  assert.equal(server.routes("delete").length, 0);
  assert.equal(placedDetail({ id, copied: 1, size: 10, path: "x" }).path, undefined, "nothing else is taken");
});

test("a late answer of the attempt that was given up does not touch the Host upload", async (t) => {
  const { server, app, expire } = setup(t);
  const release = server.hold("chunk");
  const { upload } = await start();
  const old = app.id;
  const stale = [...app.listeners];
  await expire(5000);
  assert.notEqual(upload.state.id, old);
  for (const listener of stale) listener({ detail: { id: old, ok: true, size: 10, sha256: SHA } });
  await app.emit({ id: old, ok: true, size: 10, sha256: SHA });
  assert.equal(server.routes("complete").length, 0);
  release();
  await settle();
  assert.equal(only(server)[1].chunks.join(""), CONTENT);
});

test("Retry on a card goes through the Host; attaching it again for a new place may go direct", async (t) => {
  const { server, app } = setup(t);
  server.fail("create", { status: 422, body: { detail: "win is offline." } });
  const { upload } = await start();
  assert.equal(upload.state.failure.message, "win is offline.");
  uploads.retryUpload(upload, WIN);
  await settle();
  assert.deepEqual(bodies(server).map((body) => body.direct), [true, undefined]);
  assert.equal(app.posted.length, 0);

  const second = await start();
  uploads.reattachUpload(second.upload, { body: { place: "win2" }, machine: "child:win2" });
  await settle();
  assert.equal(bodies(server).at(-1).direct, true);
  assert.deepEqual(app.ipc.map((message) => message.type), ["place_file_cancel"]);
});

test("after a fallback, Retry on the failed Host upload stays on the Host", async (t) => {
  const { server, app } = setup(t);
  server.fail("chunk", { status: 500, body: { detail: "disk full" } });
  const { upload } = await start();
  await app.emit({ id: app.id, ok: false, reason: "not_here" });
  assert.equal(upload.state.failure.message, "disk full");
  uploads.retryUpload(upload, WIN);
  await settle();
  assert.equal(app.posted.length, 1);
  assert.equal(only(server)[1].chunks.join(""), CONTENT);
});

test("a fallback on one computer does not keep another one from a direct transfer", async (t) => {
  const { server, app } = setup(t);
  const { upload } = await start();
  await app.emit({ id: app.id, ok: false, reason: "not_here" });
  uploads.reattachUpload(upload, WIN);
  await settle();
  assert.equal(bodies(server).at(-1).direct, undefined, "the same computer stays on the Host");
  uploads.reattachUpload(upload, { body: { place: "win2" }, machine: "child:win2" });
  await settle();
  assert.equal(bodies(server).at(-1).direct, true);
});

/** The file card the composer draws for `upload` (the chat has no selection, so its target is unknown). */
function cardOf(upload, name = "assets.zip") {
  const chip = chips.fileChip({}, { kind: "file", name, size: 10, upload }, () => {}, null);
  const part = (cls) => chip.node.children.find((node) => node.classList.contains(cls));
  return { update: () => chip.update(), via: () => part("chat-attach-via"), reason: () => part("chat-attach-reason") };
}

test("a file that fell back to the Host says so on its card, and keeps saying so after it is with the Host", async (t) => {
  const world = setup(t);
  const started = await start();
  const card = cardOf(started.upload);
  card.update();
  assert.equal(card.via().hidden, true, "while the app is still asked, nothing is said");
  await world.app.emit({ id: world.app.id, ok: false, reason: "not_here" });
  assert.equal(started.upload.viaHost, true);
  card.update();
  assert.equal(card.via().hidden, false);
  assert.equal(card.via().textContent, VIA_HOST_TEXT);
  assert.equal(card.via().getAttribute("title"), VIA_HOST_TITLE);
  await viaHost(world, started);
  card.update();
  assert.equal(card.via().hidden, false, "still shown once the file is ready");
});

for (const [why, options] of [
  ["a file the app never saw", { app: false }],
  ["a Host that answers direct: false", { adopt: false }],
]) {
  test(`${why} shows no note on its card`, async (t) => {
    const world = setup(t, options);
    const started = await start();
    await settle();
    const card = cardOf(started.upload);
    card.update();
    assert.equal(started.upload.viaHost, undefined);
    assert.equal(card.via().hidden, true);
    assert.equal(card.via().textContent, "");
  });
}

test("a failure's text wins over the note, and the note is back after Retry", async (t) => {
  const world = setup(t);
  world.server.fail("chunk", { status: 500, body: { detail: "disk full" } });
  const started = await start();
  const card = cardOf(started.upload);
  await world.app.emit({ id: world.app.id, ok: false, reason: "not_here" });
  card.update();
  assert.equal(started.upload.state.phase, "failed");
  assert.equal(started.upload.viaHost, true);
  assert.equal(card.reason().textContent, "disk full");
  assert.equal(card.via().hidden, true, "the failure's text is shown instead");
  uploads.retryUpload(started.upload, WIN);
  await settle();
  card.update();
  assert.equal(card.via().hidden, false, "a retried file still goes through the Host");
  assert.equal(only(world.server)[1].chunks.join(""), CONTENT);
});

test("attaching the file again on another computer takes the note away, and on the same one keeps it", async (t) => {
  const world = setup(t);
  const started = await start();
  const card = cardOf(started.upload);
  await world.app.emit({ id: world.app.id, ok: false, reason: "not_here" });
  uploads.reattachUpload(started.upload, WIN);
  await settle();
  assert.equal(started.upload.viaHost, true, "the same computer stays on the Host, so the note is still true");
  uploads.reattachUpload(started.upload, { body: { place: "win2" }, machine: "child:win2" });
  assert.equal(started.upload.viaHost, false);
  card.update();
  assert.equal(card.via().hidden, true);
  await settle();
});
