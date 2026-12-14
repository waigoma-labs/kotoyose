import assert from "node:assert/strict";
import test from "node:test";
import { COLLECT_SOURCES, leftShrank, childHasMore, childLeft, childProgressText, addPage, byToolText, collectBody, emptyTotals, errorLine, progressText, sinceFor, summaryText } from "./collect-model.js";

const now = new Date("2026-12-14T00:00:00.000Z");

test("a range maps to an RFC 3339 since, and All time to none", () => {
  assert.equal(sinceFor("all", now), null);
  assert.equal(sinceFor("unknown", now), null);
  assert.equal(sinceFor("7", now), "2026-12-07T00:00:00.000Z");
  assert.equal(sinceFor("30", now), "2026-11-14T00:00:00.000Z");
  assert.equal(sinceFor("90", now), "2026-09-15T00:00:00.000Z");
  assert.deepEqual(collectBody("all", "all", now), { source_kind: "all" });
  assert.deepEqual(collectBody("codex", "7", now), { source_kind: "codex", since: "2026-12-07T00:00:00.000Z" });
});

test("page results add up and keep the latest remaining count", () => {
  const first = addPage(emptyTotals(), { imported: 5, duplicates: 1, skipped_own: 2, files_processed: 100, files_remaining: 250, errors: [{ file: "~/a", message: "could not be read" }] });
  const second = addPage(first, { imported: 3, files_processed: 100, files_remaining: 150 });
  assert.deepEqual(second, { imported: 8, duplicates: 1, skippedOwn: 2, byTool: 0, filesProcessed: 200, filesLeft: 150, errors: [{ file: "~/a", message: "could not be read" }], scanErrors: [] });
  assert.deepEqual(emptyTotals().errors, [], "the empty totals are not shared");
  assert.equal(addPage(emptyTotals(), null).imported, 0);
});

test("the progress line reads like the spec example", () => {
  const totals = { ...emptyTotals(), imported: 1234, filesProcessed: 300, filesLeft: 2500 };
  assert.equal(progressText(totals), "Imported 1,234 turns · 300 files done, 2,500 left");
  assert.equal(progressText({ ...emptyTotals(), imported: 1, filesProcessed: 1, filesLeft: 0 }), "Imported 1 turn · 1 file done, 0 left");
  assert.equal(progressText(emptyTotals()), "Imported 0 turns · 0 files done");
});

test("the summary adds the optional sentences only when they apply", () => {
  assert.equal(summaryText({ ...emptyTotals(), imported: 10, filesProcessed: 4 }), "Imported 10 turns from 4 files.");
  assert.equal(
    summaryText({ ...emptyTotals(), imported: 1, filesProcessed: 1, duplicates: 3, skippedOwn: 1, errors: [{}, {}] }),
    "Imported 1 turn from 1 file. 3 were already imported. 1 belonged to Kotoyose's own runs. 2 files could not be read.",
  );
  assert.equal(summaryText({ ...emptyTotals(), errors: [{}] }), "Imported 0 turns from 0 files. 1 file could not be read.");
});

test("an error line is file — message", () => {
  assert.equal(errorLine({ file: "~/.codex/x.jsonl", message: "could not be read" }), "~/.codex/x.jsonl — could not be read");
});

test("a folder that cannot be scanned is counted once across pages and apart from files", () => {
  const scan = { source: "codex", file: "~/.codex/sessions", message: "could not be scanned" };
  let totals = addPage(emptyTotals(), { files_processed: 1, files_remaining: 1, scan_errors: [scan] });
  totals = addPage(totals, { files_processed: 1, files_remaining: 0, scan_errors: [scan] });
  assert.equal(totals.scanErrors.length, 1);
  assert.equal(totals.errors.length, 0);
  assert.equal(summaryText(totals), "Imported 0 turns from 2 files. 1 folder could not be scanned.");
});

test("imports started by tools get one short note, in the summary and the path-import line", () => {
  const totals = addPage(addPage(emptyTotals(), { imported: 3, by_tool: 2, files_processed: 1, files_remaining: 1 }), { imported: 1, by_tool: 1, files_processed: 1, files_remaining: 0 });
  assert.equal(totals.byTool, 3);
  assert.match(summaryText(totals), /3 were started by tools and filed under Automated in Chat\./);
  assert.equal(byToolText(1), "1 was started by tools and filed under Automated in Chat.");
  assert.equal(byToolText(0), "");
  assert.doesNotMatch(summaryText(emptyTotals()), /Automated/);
});

test("the Cursor editor is its own source, after Cursor, and is sent by name", () => {
  const values = COLLECT_SOURCES.map((item) => item.value);
  assert.deepEqual(values, ["all", "claude", "codex", "cursor", "cursor-editor", "grok"]);
  assert.equal(COLLECT_SOURCES.find((item) => item.value === "cursor-editor").label, "Cursor (editor)");
  assert.deepEqual(collectBody("cursor-editor", "all", now), { source_kind: "cursor-editor" });
});

test("a child Collect continues only while pages read something and the left-over count shrinks", () => {
  const page = (left, scanned) => ({ result: { files_remaining: left, files_scanned: scanned } });
  assert.equal(childLeft({ imported: 2 }), 0);
  assert.equal(childLeft(page(5, 1)), 5);
  assert.equal(childHasMore(null, page(5, 200)), true);
  assert.equal(childHasMore(5, page(3, 200)), true);
  assert.equal(childHasMore(3, page(3, 200)), false, "no shrink");
  assert.equal(childHasMore(null, page(0, 200)), false, "nothing left");
  assert.equal(childHasMore(null, page(4, 0)), false, "nothing read");
  assert.equal(childHasMore(null, { imported: 2 }), false, "an old child reports no count");
});

test("the same unreadable file is listed once however many pages report it, and the left-over count must shrink", () => {
  const error = { source: "cursor-editor", file: "~/state.vscdb#a", message: "could not be read" };
  let totals = addPage(emptyTotals(), { errors: [error], files_remaining: 5 });
  totals = addPage(totals, { errors: [{ ...error }, { ...error, file: "~/state.vscdb#b" }], files_remaining: 5 });
  assert.deepEqual(totals.errors.map((item) => item.file), ["~/state.vscdb#a", "~/state.vscdb#b"]);
  assert.equal(leftShrank(null, 5), true);
  assert.equal(leftShrank(5, 4), true);
  assert.equal(leftShrank(5, 5), false);
  assert.equal(leftShrank(5, undefined), true);
});

test("the child progress line shows the running totals, with singular and plural and thousands separators", () => {
  assert.equal(childProgressText({ imported: 12, pages: 3, left: 1234 }), "Imported 12 turns · 3 pages · 1,234 left");
  assert.equal(childProgressText({ imported: 1, pages: 1, left: 1 }), "Imported 1 turn · 1 page · 1 left");
  assert.equal(childProgressText({ imported: 1234, pages: 200, left: 0 }), "Imported 1,234 turns · 200 pages");
  assert.equal(childProgressText({ imported: 0, pages: 0 }), "Imported 0 turns · 0 pages");
});

test("the child progress line leaves out the left part when it is 0, null or unknown", () => {
  assert.equal(childProgressText({ imported: 2, pages: 1, left: 0 }), "Imported 2 turns · 1 page");
  assert.equal(childProgressText({ imported: 2, pages: 1, left: null }), "Imported 2 turns · 1 page");
  assert.equal(childProgressText({ imported: 2, pages: 1 }), "Imported 2 turns · 1 page");
  assert.equal(childProgressText(), "Imported 0 turns · 0 pages");
});
