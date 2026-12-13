import assert from "node:assert/strict";
import { test } from "node:test";
import { changesSignature, collectChanges } from "./changes-model.js";

const call = (id, extra = {}) => ({ kind: "tool_call", payload: { type: "tool_call", id, tool_kind: "edit", title: "Edit", ...extra } });
const update = (id, diffs) => ({ kind: "tool_call_update", payload: { type: "tool_call_update", id, status: "completed", output: { diffs } } });
const diff = (path, oldText, newText) => ({ path, old_text: oldText, new_text: newText });

test("diffs are grouped by path, summed, and the latest change comes first", () => {
  const changes = collectChanges([
    { events: [call("a"), update("a", [diff("src/a.js", "1", "1\n2")]), call("b"), update("b", [diff("src/b.js", "", "x")])] },
    { events: [call("c"), update("c", [diff("src/a.js", "1\n2", "1\n2\n3\n4")])] },
  ]);
  assert.deepEqual(changes.files.map((file) => file.path), ["src/a.js", "src/b.js"]);
  assert.equal(changes.files[0].diffs.length, 2);
  assert.deepEqual([changes.files[0].additions, changes.files[0].deletions], [3, 0]);
  assert.deepEqual([changes.files[1].additions, changes.files[1].deletions], [1, 0]);
  assert.deepEqual([changes.additions, changes.deletions], [4, 0]);
});

test("a call and its updates are one entry, and events without diffs add nothing", () => {
  const changes = collectChanges([{ events: [call("a"), update("a", [diff("f", "a", "b")]), update("a", [diff("f", "a", "b")]),
    call("r", { tool_kind: "read" }), { kind: "usage", payload: { type: "usage" } }] }]);
  assert.equal(changes.files.length, 1);
  assert.equal(changes.files[0].diffs.length, 1);
  assert.deepEqual([changes.additions, changes.deletions], [1, 1]);
});

test("nothing yet is an empty result, and diffs without a path are skipped", () => {
  assert.deepEqual(collectChanges([]), { files: [], additions: 0, deletions: 0 });
  assert.deepEqual(collectChanges(null), { files: [], additions: 0, deletions: 0 });
  assert.equal(collectChanges([{ events: [call("a"), update("a", [{ old_text: "a", new_text: "b" }])] }]).files.length, 0);
});

test("the signature moves when a file changes, not when nothing does", () => {
  const events = [call("a"), update("a", [diff("f", "a", "b")])];
  const before = changesSignature(collectChanges([{ events }]));
  assert.equal(changesSignature(collectChanges([{ events: [...events] }])), before);
  const after = changesSignature(collectChanges([{ events: [...events, call("b"), update("b", [diff("f", "b", "c")])] }]));
  assert.notEqual(after, before);
});

test("a live turn's new summary object reuses the same diff objects, so counts are not recomputed", () => {
  const events = [
    { seq: 1, kind: "tool_call", payload: { type: "tool_call", id: "a", tool_kind: "edit", title: "Edit" } },
    { seq: 2, kind: "tool_call_update", payload: { type: "tool_call_update", id: "a", status: "completed", output: { diffs: [{ path: "x.js", old_text: "1", new_text: "2" }] } } },
  ];
  const first = collectChanges([{ events }]);
  const second = collectChanges([{ events: [...events] }]);
  assert.equal(second.files[0].diffs[0], first.files[0].diffs[0]);
});
