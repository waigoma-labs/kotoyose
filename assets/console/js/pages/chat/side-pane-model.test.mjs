import assert from "node:assert/strict";
import { test } from "node:test";
import {
  SIDE_PANE_KEYS, SIDE_PANE_LIMITS, activateTab, clampWidth, closeTab, createSidePaneStorage, createTemporaryShowing, normalizeTabs,
  openTab, releaseAutomatic, summaryLabel, tabForKey, widthBounds, widthForKey,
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
  return { getItem: (k) => map.get(k) ?? null, setItem: (k, v) => map.set(k, String(v)), removeItem: (k) => map.delete(k), map };
}

test("width, open state and the open tabs are saved; the old per-conversation panel key is removed", () => {
  const storage = memory();
  storage.setItem(SIDE_PANE_KEYS.legacyPanel, JSON.stringify({ panel: "agents", key: "chat:one" }));
  const saved = createSidePaneStorage(() => storage);
  assert.equal(saved.loadWidth(), null);
  assert.equal(saved.loadOpen(), false);
  saved.saveWidth(412.6);
  saved.saveOpen(true);
  saved.saveTabs({ tabs: ["agents", "changes"], active: "changes" });
  assert.equal(storage.map.get(SIDE_PANE_KEYS.width), "413");
  assert.equal(saved.loadWidth(), 413);
  assert.equal(saved.loadOpen(), true);
  assert.deepEqual(saved.loadTabs(["changes", "agents"]), { tabs: ["agents", "changes"], active: "changes" });
  assert.equal(storage.map.has(SIDE_PANE_KEYS.legacyPanel), false, "cleaned up");
  assert.deepEqual(saved.loadTabs(["changes"]), { tabs: ["changes"], active: "changes" }, "a panel that no longer exists is dropped");
  storage.setItem(SIDE_PANE_KEYS.tabs, "not json");
  assert.deepEqual(saved.loadTabs(["changes"]), { tabs: [], active: null });
});

test("tabs: opening adds once and activates; closing hands over to the neighbour", () => {
  const empty = { tabs: [], active: null };
  const one = openTab(empty, "changes");
  assert.deepEqual(one, { tabs: ["changes"], active: "changes" });
  const two = openTab(one, "agents");
  assert.deepEqual(two, { tabs: ["changes", "agents"], active: "agents" });
  assert.deepEqual(openTab(two, "changes"), { tabs: ["changes", "agents"], active: "changes" }, "no duplicate");
  assert.deepEqual(closeTab(two, "agents"), { tabs: ["changes"], active: "changes" });
  assert.deepEqual(closeTab({ tabs: ["a", "b", "c"], active: "b" }, "b"), { tabs: ["a", "c"], active: "c" });
  assert.deepEqual(closeTab({ tabs: ["a", "b", "c"], active: "c" }, "c"), { tabs: ["a", "b"], active: "b" });
  assert.deepEqual(closeTab({ tabs: ["a", "b"], active: "a" }, "b"), { tabs: ["a"], active: "a" }, "a background tab leaves the active one");
  assert.deepEqual(closeTab(one, "changes"), empty);
  assert.equal(closeTab(one, "nope"), one);
  assert.deepEqual(activateTab(two, "changes"), { tabs: ["changes", "agents"], active: "changes" });
  assert.equal(activateTab(two, "nope"), two);
});

test("tab keys wrap round, Home and End jump, others do nothing", () => {
  const tabs = ["a", "b", "c"];
  assert.equal(tabForKey(tabs, "a", "ArrowRight"), "b");
  assert.equal(tabForKey(tabs, "c", "ArrowRight"), "a");
  assert.equal(tabForKey(tabs, "a", "ArrowLeft"), "c");
  assert.equal(tabForKey(tabs, "b", "Home"), "a");
  assert.equal(tabForKey(tabs, "b", "End"), "c");
  assert.equal(tabForKey(tabs, "b", "x"), null);
  assert.equal(tabForKey([], "a", "ArrowRight"), null);
});

test("a saved tab state is made safe", () => {
  assert.deepEqual(normalizeTabs({ tabs: ["a", "a", "zzz", "b"], active: "b" }, ["a", "b"]), { tabs: ["a", "b"], active: "b" });
  assert.deepEqual(normalizeTabs({ tabs: ["a"], active: "gone" }, ["a"]), { tabs: ["a"], active: "a" });
  assert.deepEqual(normalizeTabs(null, ["a"]), { tabs: [], active: null });
});

test("a row's accessible text separates its counts", () => {
  assert.equal(summaryLabel("Agents", [{ text: "1 running" }, { text: "needs approval" }]), "Agents: 1 running, needs approval");
  assert.equal(summaryLabel("Changes", []), "Changes");
});

test("undoing an automatic showing: a pane it opened closes; a tab it added goes and the previous tab returns", () => {
  const state = { tabs: ["changes", "agents"], active: "agents" };
  assert.deepEqual(releaseAutomatic({ panel: "agents", addedPane: true, addedTab: true, previous: null }, state),
    { closePane: true, state: { tabs: ["changes"], active: "changes" } }, "the pane closes and its added tab goes too");
  assert.deepEqual(releaseAutomatic({ panel: "agents", addedPane: false, addedTab: true, previous: "changes" }, state),
    { closePane: false, state: { tabs: ["changes"], active: "changes" } });
  assert.deepEqual(releaseAutomatic({ panel: "agents", addedPane: false, addedTab: false, previous: "changes" }, state),
    { closePane: false, state: { tabs: ["changes", "agents"], active: "changes" } }, "an existing tab is only left again");
  const moved = { tabs: ["changes", "agents"], active: "changes" };
  assert.deepEqual(releaseAutomatic({ panel: "agents", addedPane: false, addedTab: false, previous: "changes" }, moved),
    { closePane: false, state: moved }, "the owner already moved away: nothing to restore");
});

test("storage that throws or is missing never breaks the pane", () => {
  const saved = createSidePaneStorage(() => { throw new Error("denied"); });
  saved.saveWidth(300);
  saved.saveOpen(true);
  assert.equal(saved.loadWidth(), null);
  assert.equal(saved.loadOpen(), false);
  assert.deepEqual(createSidePaneStorage(() => null).loadTabs(["a"]), { tabs: [], active: null });
});

test("a temporary showing is released only while nobody touched the pane", () => {
  const showing = createTemporaryShowing();
  assert.equal(showing.shouldRelease(), false);
  showing.begin({ panel: "agents" });
  assert.equal(showing.shouldRelease(), true);
  showing.touch();
  assert.equal(showing.shouldRelease(), false);
  assert.equal(showing.isAutomatic(), true);
  showing.end();
  assert.equal(showing.isAutomatic(), false);
  showing.begin({ panel: "agents" });
  assert.equal(showing.shouldRelease(), true, "a new showing starts untouched");
});
