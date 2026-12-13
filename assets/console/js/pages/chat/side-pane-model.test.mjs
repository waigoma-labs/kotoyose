import assert from "node:assert/strict";
import { test } from "node:test";
import {
  SIDE_PANE_KEYS, SIDE_PANE_LIMITS, clampWidth, createSidePaneStorage, createTemporaryShowing, widthBounds, widthForKey,
} from "./side-pane-model.js";

test("the pane is at least 280px, at most 60% of the room, and the chat keeps 360px", () => {
  assert.deepEqual(widthBounds(1000), { min: 280, max: 600 });
  assert.deepEqual(widthBounds(800), { min: 280, max: 440 }, "800 - 360 is tighter than 60%");
  assert.deepEqual(widthBounds(600), { min: 280, max: 280 }, "too narrow: the minimum wins, never below it");
  assert.deepEqual(widthBounds(0), { min: 280, max: Infinity }, "no room known: no upper limit, not a huge number");
  assert.equal(widthForKey("End", 400, 0), null, "End has no limit to go to while the room is unknown");
  assert.equal(clampWidth(900, 0), 900, "an unknown room never shrinks the chosen width");
  assert.equal(clampWidth(100, 1000), 280);
  assert.equal(clampWidth(900, 1000), 600);
  assert.equal(clampWidth(412.4, 1000), 412);
  assert.equal(clampWidth(Number.NaN, 1000), SIDE_PANE_LIMITS.fallback);
});

test("keys: Left widens by 24, Right narrows, Home and End jump to the limits, others do nothing", () => {
  assert.equal(widthForKey("ArrowLeft", 340, 1000), 364);
  assert.equal(widthForKey("ArrowRight", 340, 1000), 316);
  assert.equal(widthForKey("ArrowRight", 290, 1000), 280, "clamped at the minimum");
  assert.equal(widthForKey("ArrowLeft", 590, 1000), 600, "clamped at the maximum");
  assert.equal(widthForKey("Home", 400, 1000), 280);
  assert.equal(widthForKey("End", 400, 1000), 600);
  assert.equal(widthForKey("a", 400, 1000), null);
});

function memory() {
  const map = new Map();
  return { getItem: (k) => map.get(k) ?? null, setItem: (k, v) => map.set(k, String(v)), map };
}

test("width, open state and panel are saved; a panel belongs to its conversation", () => {
  const storage = memory();
  const saved = createSidePaneStorage(() => storage);
  assert.equal(saved.loadWidth(), null);
  assert.equal(saved.loadOpen(), false);
  saved.saveWidth(412.6);
  saved.saveOpen(true);
  saved.savePanel("agents", "chat:one");
  assert.equal(storage.map.get(SIDE_PANE_KEYS.width), "413");
  assert.equal(saved.loadWidth(), 413);
  assert.equal(saved.loadOpen(), true);
  assert.equal(saved.loadPanel("chat:one"), "agents");
  assert.equal(saved.loadPanel("chat:two"), null);
  assert.equal(saved.loadPanel(null), null);
  saved.savePanel("agents", null);
  assert.equal(saved.loadPanel(null), null, "a new chat has no key, so a panel is never restored for it");
  storage.setItem(SIDE_PANE_KEYS.panel, "not json");
  assert.equal(saved.loadPanel("chat:one"), null);
});

test("storage that throws or is missing never breaks the pane", () => {
  const saved = createSidePaneStorage(() => { throw new Error("denied"); });
  saved.saveWidth(300);
  saved.saveOpen(true);
  assert.equal(saved.loadWidth(), null);
  assert.equal(saved.loadOpen(), false);
  assert.equal(createSidePaneStorage(() => null).loadPanel("x"), null);
});

test("a temporary showing is released only while nobody touched the pane", () => {
  const showing = createTemporaryShowing();
  assert.equal(showing.shouldRelease(), false);
  showing.begin();
  assert.equal(showing.shouldRelease(), true);
  showing.touch();
  assert.equal(showing.shouldRelease(), false);
  assert.equal(showing.isAutomatic(), true);
  showing.end();
  assert.equal(showing.isAutomatic(), false);
  showing.begin();
  assert.equal(showing.shouldRelease(), true, "a new showing starts untouched");
});
