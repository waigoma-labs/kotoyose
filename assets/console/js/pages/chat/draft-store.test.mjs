import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";
import {
  _resetForTest, activeDraftKey, clearDraft, draftKey, isEmptyDraft, loadDraft, sameSelection, saveDraft, setActiveDraftKey,
} from "./draft-store.js";

beforeEach(_resetForTest);

test("keys_are_separate_per_project", () => {
  assert.notEqual(draftKey(null), draftKey("work"));
  saveDraft(draftKey(null), { text: "plain" });
  saveDraft(draftKey("work"), { text: "project" });
  assert.equal(loadDraft(draftKey(null)).text, "plain");
  assert.equal(loadDraft(draftKey("work")).text, "project");
  assert.equal(loadDraft(draftKey("other")), null);
});

test("clear_removes_only_that_key", () => {
  saveDraft("new:", { text: "a" });
  saveDraft("new:x", { text: "b" });
  clearDraft("new:");
  assert.equal(loadDraft("new:"), null);
  assert.equal(loadDraft("new:x").text, "b");
});

test("saved_and_loaded_drafts_are_copies", () => {
  const attachments = [{ kind: "image", name: "a.png", size: 1, mime: "image/png", dataUrl: "data:x" }];
  const selection = { model: "m", project: null };
  saveDraft("new:", { text: "t", attachments, selection });
  attachments.push({ kind: "text", name: "b", size: 1, text: "x" });
  selection.model = "changed";
  const loaded = loadDraft("new:");
  assert.equal(loaded.attachments.length, 1);
  assert.equal(loaded.attachments[0].dataUrl, "data:x");
  assert.equal(loaded.selection.model, "m");
  loaded.attachments.pop();
  loaded.selection.model = "again";
  assert.equal(loadDraft("new:").attachments.length, 1);
  assert.equal(loadDraft("new:").selection.model, "m");
});

test("empty_draft_means_no_text_no_attachments_and_default_selection", () => {
  const baseline = { model: "m", effort: null };
  assert.ok(isEmptyDraft({ text: "", attachments: [], selection: { effort: null, model: "m" } }, baseline));
  assert.ok(!isEmptyDraft({ text: "x", attachments: [], selection: baseline }, baseline));
  assert.ok(!isEmptyDraft({ text: "", attachments: [{}], selection: baseline }, baseline));
  assert.ok(!isEmptyDraft({ text: "", attachments: [], selection: { ...baseline, model: "n" } }, baseline));
  assert.ok(sameSelection({ a: 1, b: 2 }, { b: 2, a: 1 }));
});

test("active_key_defaults_to_plain_and_resets", () => {
  assert.equal(activeDraftKey(), "new:");
  setActiveDraftKey("new:work");
  assert.equal(activeDraftKey(), "new:work");
  _resetForTest();
  assert.equal(activeDraftKey(), "new:");
});
