import assert from "node:assert/strict";
import { test } from "node:test";
import { mayBeMemoCall, memoSections, memoSummary, normalizeMemo, scanMemoCalls } from "./memo-model.js";

const item = (id, kind, status = "open") => ({ id, kind, status, text: id, author: "user" });

test("open items are grouped decision, to do, note; empty kinds are left out and done is apart", () => {
  const { groups, done } = memoSections([
    item("n1", "note"), item("t1", "todo"), item("d-done", "decision", "done"), item("t2", "todo"),
  ]);
  assert.deepEqual(groups.map((group) => [group.heading, group.items.map((entry) => entry.id)]), [
    ["To do", ["t1", "t2"]], ["Good to know", ["n1"]],
  ]);
  assert.deepEqual(done.map((entry) => entry.id), ["d-done"]);
  assert.equal(memoSections([item("d", "decision")]).groups[0].heading, "Waiting for you");
});

test("a payload without items reads as an empty memo, and only an open count gives a summary", () => {
  assert.deepEqual(normalizeMemo(null), { items: [], open: 0 });
  assert.deepEqual(normalizeMemo({ items: [item("a", "todo")], open: 1 }).open, 1);
  assert.equal(memoSummary(0), null);
  assert.deepEqual(memoSummary(3), { parts: [{ text: "3 open", tone: "" }], count: 3 });
});

test("memo tool calls are recognised under the prefixes of each driver", () => {
  for (const name of [
    "update_memo", "read_memo", "mcp__kotoyose__update_memo", "read_memo (kotoyose MCP Server)",
    // Codex names every MCP call the same way, so any of them may be the memo.
    "mcpToolCall",
  ]) assert.equal(mayBeMemoCall(name), true, name);
  for (const name of ["mcp__other__update_memo", "update_memory", "Bash", "", null]) {
    assert.equal(mayBeMemoCall(name), false, String(name));
  }
});

test("a memo call counts once, when it has ended", () => {
  const pending = new Set();
  const events = [
    { kind: "tool_call", id: "1", name: "mcp__kotoyose__update_memo", status: "in_progress" },
    { kind: "tool_call", id: "2", name: "Bash", status: "in_progress" },
    { kind: "tool_result", id: "2", is_error: false },
  ];
  assert.equal(scanMemoCalls(events, 0, pending), false);
  events.push({ kind: "tool_call_update", id: "1", status: "in_progress" });
  assert.equal(scanMemoCalls(events, 3, pending), false);
  events.push({ kind: "tool_result", id: "1", is_error: false });
  assert.equal(scanMemoCalls(events, 4, pending), true);
  events.push({ kind: "tool_result", id: "1", is_error: false });
  assert.equal(scanMemoCalls(events, 5, pending), false);
});

test("a call that ends by an update counts too", () => {
  const pending = new Set();
  assert.equal(scanMemoCalls([
    { kind: "tool_call", id: "1", name: "update_memo (kotoyose MCP Server)", status: "pending" },
    { kind: "tool_call_update", id: "1", status: "completed" },
  ], 0, pending), true);
});
