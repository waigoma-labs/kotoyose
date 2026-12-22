import assert from "node:assert/strict";
import { test } from "node:test";
import {
  FILE_STATUS, NO_PLACE_TEXT, applyFailed, applyLoaded, beginOpen, fileName, initialFileState, splitLines, targetLine,
  truncatedNote, viewKind, clipLine, resolveFilePlace, MAX_LINE_CHARS, beginDownload, canDownload, endDownload, isHostPlace,
} from "./file-panel-model.js";

const open = (state, path, line = null) => beginOpen(state, { place: "dev", path, line });

test("nothing opened is the empty state", () => {
  const state = initialFileState();
  assert.equal(state.status, FILE_STATUS.EMPTY);
  assert.equal(viewKind(state), "empty");
});

test("open → loading → loaded", () => {
  let state = open(initialFileState(), "/srv/a.rs", 12);
  assert.deepEqual([state.status, state.seq, state.line, viewKind(state)], ["loading", 1, 12, "loading"]);
  state = applyLoaded(state, 1, { path: "/srv/a.rs", size: 5, truncated: false, binary: false, content: "x\n" });
  assert.equal(state.status, FILE_STATUS.LOADED);
  assert.equal(viewKind(state), "text");
});

test("a failure keeps the server's message", () => {
  const state = applyFailed(open(initialFileState(), "/x"), 1, "outside the place's folders");
  assert.deepEqual([state.status, state.message, viewKind(state)], ["error", "outside the place's folders", "error"]);
});

test("a late answer for an earlier file does not replace the one opened since", () => {
  let state = open(initialFileState(), "/a");
  state = open(state, "/b");
  const stale = applyLoaded(state, 1, { content: "A" });
  assert.equal(stale, state);
  assert.equal(applyFailed(state, 1, "late"), state);
  state = applyLoaded(state, 2, { content: "B" });
  assert.equal(state.data.content, "B");
  assert.equal(state.path, "/b");
});

test("an answer that arrives twice is ignored the second time", () => {
  let state = applyLoaded(open(initialFileState(), "/a"), 1, { content: "one" });
  state = applyLoaded(state, 1, { content: "two" });
  assert.equal(state.data.content, "one");
});

test("a new open drops the old text and error at once", () => {
  let state = applyLoaded(open(initialFileState(), "/a", 3), 1, { content: "A" });
  state = open(state, "/b");
  assert.deepEqual([state.data, state.message, state.line, state.status], [null, null, null, "loading"]);
});

test("without a place the open is an error and nothing is requested", () => {
  const state = beginOpen(initialFileState(), { place: null, path: "/a" });
  assert.deepEqual([state.status, state.message], ["error", NO_PLACE_TEXT]);
  assert.equal(applyLoaded(state, state.seq, { content: "x" }), state);
});

test("binary, blank and text bodies are told apart", () => {
  const loaded = (data) => applyLoaded(open(initialFileState(), "/a"), 1, data);
  assert.equal(viewKind(loaded({ binary: true, content: "" })), "binary");
  assert.equal(viewKind(loaded({ binary: false, content: "" })), "blank");
  assert.equal(viewKind(loaded({ binary: false, content: "hi" })), "text");
});

test("lines split without an empty last line, whatever the line ending", () => {
  assert.deepEqual(splitLines("a\nb\n"), ["a", "b"]);
  assert.deepEqual(splitLines("a\r\nb"), ["a", "b"]);
  assert.deepEqual(splitLines("a\n\n"), ["a", ""]);
  assert.deepEqual(splitLines(""), []);
});

test("the line to show must exist", () => {
  assert.equal(targetLine(3, 5), 3);
  assert.equal(targetLine(6, 5), null);
  assert.equal(targetLine(null, 5), null);
  assert.equal(targetLine(0, 5), null);
});

test("the truncation note names the size, and a whole file has none", () => {
  assert.equal(truncatedNote({ truncated: true, size: 3 * 1024 * 1024, content: "a".repeat(1024 * 1024) }), "Showing the first 1 MiB of 3 MiB");
  assert.equal(truncatedNote({ truncated: false, size: 10 }), null);
});

test("the file name is the last path segment", () => {
  assert.equal(fileName("/srv/p/a.rs"), "a.rs");
  assert.equal(fileName("C:/x/y.txt"), "y.txt");
  assert.equal(fileName("C:\\x\\y.txt"), "y.txt");
});

test("the truncation note shows the real cut size, counted in bytes", () => {
  assert.equal(truncatedNote({ truncated: true, size: 3 * 1024 * 1024, content: "a".repeat(512 * 1024) }), "Showing the first 512 KiB of 3 MiB");
  assert.equal(truncatedNote({ truncated: true, size: 4096, content: "é".repeat(1024) }), "Showing the first 2 KiB of 4 KiB");
});

test("a long line is cut with a marker; short ones are untouched", () => {
  assert.equal(clipLine("abc"), "abc");
  assert.equal(clipLine("x".repeat(MAX_LINE_CHARS)), "x".repeat(MAX_LINE_CHARS));
  assert.equal(clipLine("x".repeat(MAX_LINE_CHARS + 1)), `${"x".repeat(MAX_LINE_CHARS)}… (line truncated)`);
});

test("the place of the turn with the link wins, then the conversation's, then the selection's, else none", () => {
  assert.equal(resolveFilePlace({ turnPlace: "t", conversationPlace: "c", selectedPlace: "s" }), "t");
  assert.equal(resolveFilePlace({ conversationPlace: "c", selectedPlace: "s" }), "c");
  assert.equal(resolveFilePlace({ selectedPlace: "s" }), "s");
  assert.equal(resolveFilePlace({}), null);
  const state = beginOpen(initialFileState(), { place: resolveFilePlace({}), path: "/a" });
  assert.equal(state.message, NO_PLACE_TEXT);
});

test("only a Markdown file has a preview, and it opens rendered unless a line was asked for", async () => {
  const { FILE_MODE, hasPreview, initialMode } = await import("./file-panel-model.js");
  assert.equal(hasPreview("/r/README.md"), true);
  assert.equal(hasPreview("/r/a.rs"), false);
  assert.equal(initialMode("/r/README.md", null), FILE_MODE.PREVIEW);
  assert.equal(initialMode("/r/README.md", 4), FILE_MODE.CODE);
  assert.equal(initialMode("/r/a.rs", null), FILE_MODE.CODE);
});

test("only a known place on the Host can be downloaded from", () => {
  const places = [{ name: "dev", on: "host" }, { name: "old" }, { name: "win", on: "child:win" }];
  assert.equal(isHostPlace(places, "dev"), true);
  assert.equal(isHostPlace(places, "old"), true, "a place without a machine is on the Host");
  assert.equal(isHostPlace(places, "win"), false);
  assert.equal(isHostPlace(places, "gone"), false);
  assert.equal(isHostPlace(undefined, "dev"), false);
});

test("download is offered for a file that was read, binary or not, on the Host only", () => {
  const loading = open(initialFileState(), "/a.bin");
  assert.equal(canDownload(loading, true), false);
  const loaded = applyLoaded(loading, 1, { binary: true });
  assert.equal(canDownload(loaded, true), true);
  assert.equal(canDownload(loaded, false), false);
  assert.equal(canDownload(applyFailed(loading, 1, "no"), true), false);
});

test("a download's outcome belongs to the file it was asked for", () => {
  const loaded = applyLoaded(open(initialFileState(), "/a"), 1, {});
  const busy = beginDownload(loaded);
  assert.equal(busy.downloading, true);
  assert.deepEqual([endDownload(busy, 1).downloading, endDownload(busy, 1).downloadError], [false, null]);
  assert.equal(endDownload(busy, 1, "too large").downloadError, "too large");
  assert.equal(endDownload(busy, 1, "").downloadError, "Could not download the file.");
  assert.equal(beginDownload(endDownload(busy, 1, "x")).downloadError, null, "a retry clears the reason");
  const next = open(busy, "/b");
  assert.deepEqual([next.downloading, next.downloadError], [false, null]);
  assert.equal(endDownload(next, 1, "late"), next);
});
