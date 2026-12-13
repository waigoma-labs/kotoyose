import assert from "node:assert/strict";
import { test } from "node:test";
import { diffStats } from "./diff-stats.js";

test("old and new text are counted by changed line", () => {
  assert.deepEqual(diffStats({ old_text: "a\nb\nc", new_text: "a\nB\nc\nd" }), { additions: 2, deletions: 1 });
  assert.deepEqual(diffStats({ old_text: "", new_text: "x\ny" }), { additions: 2, deletions: 0 });
  assert.deepEqual(diffStats({ old_text: "x\ny\n", new_text: "" }), { additions: 0, deletions: 2 });
});

test("a unified patch skips its file headers and counts only hunk lines", () => {
  const unified = "--- a/f.js\n+++ b/f.js\n@@ -1,3 +1,3 @@\n keep\n-old\n+new\n+more\n";
  assert.deepEqual(diffStats({ unified }), { additions: 2, deletions: 1 });
});

test("unified wins over text, and a diff with nothing counts zero", () => {
  assert.deepEqual(diffStats({ unified: "@@ -1 +1 @@\n-a\n+b", old_text: "1\n2\n3", new_text: "" }), { additions: 1, deletions: 1 });
  assert.deepEqual(diffStats({ path: "f" }), { additions: 0, deletions: 0 });
  assert.deepEqual(diffStats(null), { additions: 0, deletions: 0 });
});

test("a diff past the line limit counts whole sides", () => {
  const big = Array.from({ length: 2100 }, (_, i) => `l${i}`).join("\n");
  assert.deepEqual(diffStats({ old_text: big, new_text: "x" }), { additions: 1, deletions: 2100 });
});

test("a diff object is counted once: the same object gives the same answer without another line diff", () => {
  const diff = { old_text: "a\nb", new_text: "a\nc" };
  const first = diffStats(diff);
  assert.equal(diffStats(diff), first);
  diff.new_text = "changed afterwards";
  assert.equal(diffStats(diff), first, "diffs are immutable once recorded, so the first count stands");
});
