import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";

installFakeDom();
const { mountChangesPanel } = await import("./changes-panel.js");

const edit = [
  { kind: "tool_call", payload: { type: "tool_call", id: "a", tool_kind: "edit", title: "Edit" } },
  { kind: "tool_call_update", payload: { type: "tool_call_update", id: "a", status: "completed", output: { diffs: [{ path: "f.js", old_text: "1", new_text: "1\n2\n3" }] } } },
];

test("the figures of the Changes tab and menu are the same with older turns not loaded; the panel says so inside", () => {
  const panel = mountChangesPanel();
  panel.update([{ events: edit }]);
  assert.deepEqual(panel.summary().parts.map((part) => part.text), ["+2", "−0"]);
  panel.update([{ events: edit }], { olderNotLoaded: true });
  assert.deepEqual(panel.summary().parts.map((part) => part.text), ["+2", "−0"]);
  assert.ok(panel.node.all("p").some((p) => p.textContent === "Older turns are not loaded."));
  panel.update([{ events: edit }], { olderNotLoaded: false });
  assert.ok(!panel.node.all("p").some((p) => p.textContent === "Older turns are not loaded."));
});
