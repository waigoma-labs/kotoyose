import assert from "node:assert/strict";
import { test } from "node:test";
import {
  applyOrder, collapseKey, dropSlot, edgeScrollDelta, groupSessions, newProjectPosition, NO_PROJECT_KEY, reorderNames,
  slotToIndex, withinSection,
} from "./projects-model.js";

test("reorderNames moves one name to its final index and ignores bad indexes", () => {
  const names = ["a", "b", "c", "d"];
  assert.deepEqual(reorderNames(names, 0, 2), ["b", "c", "a", "d"]);
  assert.deepEqual(reorderNames(names, 3, 0), ["d", "a", "b", "c"]);
  assert.deepEqual(reorderNames(names, 1, 1), names);
  assert.deepEqual(reorderNames(names, -1, 2), names);
  assert.deepEqual(reorderNames(names, 1, 4), names);
  assert.deepEqual(names, ["a", "b", "c", "d"], "the input is not mutated");
});

test("dropSlot picks the gap by the midpoints of the groups; slotToIndex gives the final index", () => {
  const rects = [{ top: 0, bottom: 40 }, { top: 50, bottom: 90 }, { top: 100, bottom: 140 }];
  assert.equal(dropSlot(rects, -10), 0);
  assert.equal(dropSlot(rects, 19), 0);
  assert.equal(dropSlot(rects, 21), 1);
  assert.equal(dropSlot(rects, 80), 2);
  assert.equal(dropSlot(rects, 500), 3);
  assert.equal(dropSlot([], 5), 0);
  // Dragging the first group to the slot after the second one lands at index 1; before itself or after itself is a no-op.
  assert.equal(slotToIndex(0, 2), 1);
  assert.equal(slotToIndex(0, 0), 0);
  assert.equal(slotToIndex(0, 1), 0);
  assert.equal(slotToIndex(2, 0), 0);
});

test("withinSection allows a margin around the section and rejects an empty one", () => {
  const rects = [{ top: 100, bottom: 140 }, { top: 150, bottom: 200 }];
  assert.equal(withinSection(rects, 110), true);
  assert.equal(withinSection(rects, 80), true);
  assert.equal(withinSection(rects, 70), false);
  assert.equal(withinSection(rects, 230), false);
  assert.equal(withinSection([], 0), false);
});

test("edgeScrollDelta scrolls near the edges only, faster the closer the pointer is", () => {
  const box = { top: 100, bottom: 500 };
  assert.equal(edgeScrollDelta(300, box), 0);
  assert.ok(edgeScrollDelta(110, box) < 0);
  assert.ok(edgeScrollDelta(490, box) > 0);
  assert.ok(edgeScrollDelta(495, box) > edgeScrollDelta(470, box));
  assert.equal(edgeScrollDelta(50, box), -14);
});

test("newProjectPosition goes one before the lowest unpinned position and ignores pinned ones", () => {
  assert.equal(newProjectPosition([]), 0);
  assert.equal(newProjectPosition([{ pinned: true, position: -5 }]), 0);
  assert.equal(newProjectPosition([{ pinned: false, position: 3 }, { pinned: false, position: 1 }, { pinned: true, position: -9 }]), 0);
  assert.equal(newProjectPosition([{ pinned: false, position: 0 }]), -1);
});

test("applyOrder numbers only the named projects", () => {
  const projects = [{ name: "a", position: 5 }, { name: "b", position: 5 }, { name: "z", position: 9 }];
  assert.deepEqual(applyOrder(projects, ["b", "a"]), [{ name: "a", position: 1 }, { name: "b", position: 0 }, { name: "z", position: 9 }]);
});

test("both sections follow position, with the latest session as the tie-breaker among equal positions", () => {
  const project = (name, pinned, position) => ({ name, pinned, position });
  const projects = [
    project("p-b", true, 1), project("p-a", true, 0), project("u-old", false, 0), project("u-new", false, 0),
    project("u-first", false, -1), project("u-last", false, 2),
  ];
  const sessions = [
    { conversation_key: "1", project: "u-old", last_seen_at: "2026-12-01T00:00:00Z" },
    { conversation_key: "2", project: "u-new", last_seen_at: "2026-12-05T00:00:00Z" },
    { conversation_key: "3", project: "u-last", last_seen_at: "2026-12-09T00:00:00Z" },
    { conversation_key: "4", project: null },
  ];
  const { pinned, unpinned } = groupSessions(sessions, projects);
  assert.deepEqual(pinned.map((g) => g.project.name), ["p-a", "p-b"]);
  assert.deepEqual(unpinned.map((g) => g.project?.name ?? null), ["u-first", "u-new", "u-old", "u-last", null]);
});

test("collapseKey uses the project name or the reserved No project token", () => {
  assert.equal(collapseKey({ name: "work" }), "work");
  assert.equal(collapseKey(null), NO_PROJECT_KEY);
});
