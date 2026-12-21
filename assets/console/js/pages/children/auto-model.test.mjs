import assert from "node:assert/strict";
import { test } from "node:test";
import { autoConnections, autoPlaceName, dismissedItems, hasDismissed, noteLabel, showsRemovedList, visibleNotes } from "./auto-model.js";

test("autoConnections lists the created connections by name, and tolerates a missing record", () => {
  const auto = { connections: { "win-grok": { provider: "grok" }, "win-claude": { provider: "claude" } } };
  assert.deepEqual(autoConnections(auto), [
    { name: "win-claude", provider: "claude" },
    { name: "win-grok", provider: "grok" },
  ]);
  assert.deepEqual(autoConnections({}), []);
  assert.deepEqual(autoConnections(undefined), []);
});

test("autoPlaceName reads the place name or gives an empty string", () => {
  assert.equal(autoPlaceName({ place: { name: "win" } }), "win");
  assert.equal(autoPlaceName({ place: null }), "");
  assert.equal(autoPlaceName(null), "");
});

test("dismissedItems sorts the providers and reports the place flag", () => {
  const auto = { dismissed_providers: ["grok", "claude"], place_dismissed: true };
  assert.deepEqual(dismissedItems(auto), { providers: ["claude", "grok"], place: true });
  assert.deepEqual(dismissedItems({}), { providers: [], place: false });
  assert.equal(hasDismissed({ dismissed_providers: ["grok"] }), true);
  assert.equal(hasDismissed({ place_dismissed: true }), true);
  assert.equal(hasDismissed({ dismissed_providers: [], place_dismissed: false }), false);
  assert.equal(hasDismissed(undefined), false);
});

test("the Removed by hand list shows only when automatic setup is on, the child is not revoked and something was removed", () => {
  const removed = { enabled: true, dismissed_providers: ["grok"] };
  assert.equal(showsRemovedList(removed), true);
  assert.equal(showsRemovedList(removed, { revoked: true }), false);
  assert.equal(showsRemovedList({ ...removed, enabled: false }), false);
  assert.equal(showsRemovedList({ enabled: true, place_dismissed: true }), true);
  assert.equal(showsRemovedList({ enabled: true }), false);
  assert.equal(showsRemovedList(undefined), false);
});

test("visibleNotes drops only the routine created notes and keeps exists, place_exists and the rest in order", () => {
  const notes = [
    { kind: "created", subject: "win-claude", message: "created" },
    { kind: "exists", subject: "win-grok", message: "exists" },
    { kind: "place_created", subject: "win", message: "place" },
    { kind: "place_exists", subject: "win", message: "place exists" },
    { kind: "removal_pending", subject: "win-old", message: "pending" },
    { kind: "kept_edited", subject: "win-edit", message: "edited" },
    { kind: "rejected", subject: "win-x", message: "rejected" },
  ];
  assert.deepEqual(visibleNotes({ notes }).map((note) => note.kind),
    ["exists", "place_exists", "removal_pending", "kept_edited", "rejected"]);
});

test("visibleNotes hides the dismissed kinds only when asked to (the Removed by hand list is shown)", () => {
  const notes = [
    { kind: "dismissed", subject: "grok", message: "dismissed" },
    { kind: "place_dismissed", subject: null, message: "place dismissed" },
    { kind: "removed", subject: "old", message: "removed" },
  ];
  assert.deepEqual(visibleNotes({ notes }).map((note) => note.kind), ["dismissed", "place_dismissed", "removed"]);
  assert.deepEqual(visibleNotes({ notes }, { hideDismissed: true }).map((note) => note.kind), ["removed"]);
});

test("visibleNotes skips notes without a message and tolerates a missing list", () => {
  assert.deepEqual(visibleNotes({ notes: [null, { kind: "removed", message: "" }, { kind: "removed", message: "gone" }] }),
    [{ kind: "removed", message: "gone" }]);
  assert.deepEqual(visibleNotes({}), []);
});

test("noteLabel names the known kinds and falls back to the kind", () => {
  assert.equal(noteLabel("kept_compose_alias"), "Kept (compose alias)");
  assert.equal(noteLabel("place_dismissed"), "Place not recreated");
  assert.equal(noteLabel("exists"), "Already exists");
  assert.equal(noteLabel("something_new"), "something_new");
  assert.equal(noteLabel(undefined), "Note");
});
