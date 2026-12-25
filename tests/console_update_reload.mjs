// A window left open over a Host update: when it takes the new Console by itself, and when it asks.
import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "./support/fake-dom.mjs";

installFakeDom({});
const { createConsoleUpdate } = await import("../assets/console/js/components/console-update.js");

function fixture(kept = new Map()) {
  const f = { kept, hidden: false, unsaved: false, reloads: 0, confirmed: true, asked: 0 };
  let changed;
  f.update = createConsoleUpdate({
    storage: { getItem: (key) => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value) },
    isHidden: () => f.hidden, unsaved: () => f.unsaved, reload: () => { f.reloads += 1; },
    onVisibilityChange: (handler) => { changed = handler; },
    confirm: async () => { f.asked += 1; return f.confirmed; },
  });
  f.hide = () => { f.hidden = true; changed(); };
  f.button = () => f.update.node.all("button")[0];
  return f;
}

test("the same Console, also after a restart, changes nothing", () => {
  const f = fixture();
  for (const version of ["a", "a", undefined]) f.update.seen(version);
  f.hide();
  assert.deepEqual([f.update.node.hidden, f.reloads], [true, 0]);
});

test("a new Console is offered in view and taken once out of view", () => {
  const f = fixture();
  f.update.seen("a");
  f.update.seen("b");
  assert.deepEqual([f.update.node.hidden, f.reloads], [false, 0]);
  f.hide();
  f.update.seen("b");
  assert.equal(f.reloads, 1);

  // The reload brought the old page back: it is offered, not tried again.
  const again = fixture(f.kept);
  again.update.seen("a");
  again.update.seen("b");
  again.hide();
  assert.deepEqual([again.update.node.hidden, again.reloads], [false, 0]);
  again.update.seen("c");
  assert.equal(again.reloads, 1);
});

test("unsaved work keeps the window as it is until the owner says so", async () => {
  const f = fixture();
  f.unsaved = true;
  f.update.seen("a");
  f.update.seen("b");
  f.hide();
  assert.equal(f.reloads, 0);
  f.confirmed = false;
  await f.button().click();
  assert.deepEqual([f.asked, f.reloads], [1, 0]);
  f.confirmed = true;
  await f.button().click();
  assert.equal(f.reloads, 1);
});
