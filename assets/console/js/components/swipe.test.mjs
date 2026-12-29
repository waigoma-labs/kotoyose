import assert from "node:assert/strict";
import { test } from "node:test";
import { dragCommits, releaseSpeed, scrollTaken, swipeAction, swipeAxis, swipeDirection, swipeStartAllowed } from "./swipe.js";

test("a stroke starts anywhere but the edges, a field, a selection, an overlay or a zoomed page", () => {
  const at = (x, extra = {}) => swipeStartAllowed({ x, width: 360, ...extra });
  assert.equal(at(180), true);
  assert.equal(at(24), true);
  assert.equal(at(23), false);
  assert.equal(at(336), true);
  assert.equal(at(337), false);
  for (const reason of ["ownGesture", "selecting", "overlay", "zoomed"]) assert.equal(at(180, { [reason]: true }), false, reason);
});

test("the first movement decides between a sideways stroke and a scroll or a long press", () => {
  assert.equal(swipeAxis({ dx: 6, dy: 4, ms: 20 }), null);
  assert.equal(swipeAxis({ dx: -14, dy: 5, ms: 40 }), "x");
  assert.equal(swipeAxis({ dx: 5, dy: -14, ms: 40 }), "other");
  assert.equal(swipeAxis({ dx: 12, dy: 12, ms: 40 }), "other");
  assert.equal(swipeAxis({ dx: 30, dy: 0, ms: 600 }), "other");
});

test("a swipe is far or fast enough and much more sideways than vertical", () => {
  assert.equal(swipeDirection({ dx: -120, dy: 20, ms: 600 }), "left");
  assert.equal(swipeDirection({ dx: 90, dy: -30, ms: 600 }), "right");
  assert.equal(swipeDirection({ dx: 40, dy: 4, ms: 60 }), "right", "a short flick");
  assert.equal(swipeDirection({ dx: 40, dy: 4, ms: 400 }), null, "short and slow");
  assert.equal(swipeDirection({ dx: 20, dy: 0, ms: 10 }), null, "too short even when fast");
  assert.equal(swipeDirection({ dx: 100, dy: 80, ms: 200 }), null, "diagonal");
});

test("a sideways scroller keeps the direction it can still move in", () => {
  const box = (scrollLeft) => ({ scrollLeft, scrollWidth: 500, clientWidth: 300 });
  assert.deepEqual(scrollTaken([]), { left: false, right: false });
  assert.deepEqual(scrollTaken([box(0)]), { left: true, right: false });
  assert.deepEqual(scrollTaken([box(100)]), { left: true, right: true });
  assert.deepEqual(scrollTaken([box(200)]), { left: false, right: true });
  assert.deepEqual(scrollTaken([box(0), box(200)]), { left: true, right: true });
});

test("a swipe closes the drawer in front, else opens the one on the other side", () => {
  const none = { leftOpen: false, rightOpen: false };
  const list = { leftOpen: true, rightOpen: false };
  const pane = { leftOpen: false, rightOpen: true };
  assert.equal(swipeAction("left", none), "open-right");
  assert.equal(swipeAction("right", none), "open-left");
  assert.equal(swipeAction("left", list), "close-left");
  assert.equal(swipeAction("right", list), null);
  assert.equal(swipeAction("right", pane), "close-right");
  assert.equal(swipeAction("left", pane), null);
  assert.equal(swipeAction(null, none), null);
});

test("the release speed is that of the last moments only", () => {
  assert.equal(releaseSpeed([{ x: 0, at: 0 }, { x: 40, at: 50 }, { x: 80, at: 100 }]), 0.8);
  assert.equal(releaseSpeed([{ x: 0, at: 0 }, { x: 200, at: 100 }, { x: 210, at: 400 }, { x: 210, at: 450 }]), 0, "stopped, then lifted");
  assert.equal(releaseSpeed([{ x: 0, at: 0 }, { x: 200, at: 100 }, { x: 200, at: 600 }]), 0, "held still without a move event");
  assert.equal(releaseSpeed([{ x: 0, at: 0 }, { x: 200, at: 300 }, { x: 170, at: 350 }]), -0.6, "pulled back at the end");
  assert.equal(releaseSpeed([{ x: 10, at: 5 }]), 0);
});

test("a dragged drawer goes through when far enough or flicked, and slides back otherwise", () => {
  const commits = (distance, speed = 0) => dragCommits({ distance, speed, width: 300 });
  assert.equal(commits(120), true);
  assert.equal(commits(119), false);
  assert.equal(commits(40, 0.5), true, "a short flick");
  assert.equal(commits(29, 2), false, "a twitch");
  assert.equal(commits(280, -0.5), false, "flicked back from far out");
  assert.equal(commits(280, -0.2), true, "drifting back slowly");
  assert.equal(commits(0, 0), false);
});
