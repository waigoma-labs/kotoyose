import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../tests/support/fake-dom.mjs";

/** A panel and backdrop on a phone (or with `reduced` motion), and a motion on them with the clock under the test. */
async function setup(t, { reduced = false, side = -1 } = {}) {
  const { document } = installFakeDom();
  const original = globalThis.matchMedia;
  globalThis.matchMedia = (query) => ({ matches: !(reduced && query.includes("reduced-motion")) });
  t.after(() => { globalThis.matchMedia = original; });
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { DRAWER_MS, createDrawerMotion } = await import("./drawer-motion.js");
  const panel = document.createElement("aside");
  panel.offsetWidth = 300;
  const backdrop = document.createElement("div");
  const moving = () => panel.getAttribute("data-drawer-motion");
  return { DRAWER_MS, createDrawerMotion, panel, backdrop, moving, motion: createDrawerMotion(panel, backdrop, { side }) };
}

test("the state changes at once; the closing drawer is inert until the timer ends the slide", async (t) => {
  const { motion, panel, moving, DRAWER_MS } = await setup(t);
  let open = false;
  motion.slide(true, () => { open = true; });
  assert.equal(open, true);
  assert.equal(Boolean(panel.inert), false);
  motion.slide(false, () => { open = false; });
  assert.equal(open, false);
  assert.equal(panel.inert, true);
  assert.equal(moving(), "slide");
  t.mock.timers.tick(DRAWER_MS.close + 100);
  assert.equal(moving(), null);
  assert.equal(panel.inert, false);
});

test("reversing mid-slide: the last one wins and no earlier timer cuts it short", async (t) => {
  const { motion, panel, moving, DRAWER_MS } = await setup(t);
  motion.slide(false, () => {});
  t.mock.timers.tick(DRAWER_MS.close - 10);
  motion.slide(true, () => {});
  t.mock.timers.tick(100);
  assert.equal(panel.inert, false);
  assert.equal(moving(), "slide", "the closing slide's timer is gone");
});

test("reduced motion: nothing is marked and nothing follows a finger", async (t) => {
  const { motion, panel, moving } = await setup(t, { reduced: true });
  let open = true;
  motion.slide(false, () => { open = false; });
  assert.equal(open, false);
  assert.equal(moving(), null);
  assert.equal(Boolean(panel.inert), false);
  assert.equal(motion.drag(false), null);
});

test("a drag moves the drawer from its own side, and slides back unless released with a change", async (t) => {
  const { motion, panel, backdrop, moving, DRAWER_MS } = await setup(t, { side: 1 });
  const held = motion.drag(false);
  assert.equal(held.width, 300);
  held.move(0.25);
  assert.equal(panel.style.transform, "translateX(75%)");
  assert.equal(backdrop.style.opacity, "0.25");
  assert.equal(panel.inert, true, "not open yet");
  held.release(null);
  assert.equal(panel.style.transform, undefined);
  assert.equal(moving(), "slide");
  t.mock.timers.tick(DRAWER_MS.close + 100);
  assert.equal(moving(), null);
});

test("a finger whose drawer was opened or closed meanwhile changes nothing", async (t) => {
  const { motion, panel } = await setup(t);
  const held = motion.drag(false);
  motion.slide(true, () => {});
  let released = false;
  held.move(0.5);
  held.release(() => { released = true; });
  assert.equal(released, false);
  assert.equal(panel.style.transform, undefined);
  assert.equal(panel.inert, false);
});

test("a release that changes the state leaves the drawer open, one that changes nothing slides back", async (t) => {
  const { motion, panel, moving } = await setup(t);
  motion.drag(false).release(() => motion.slide(true, () => {}));
  assert.equal(panel.inert, false);
  motion.drag(true).release(() => {});
  assert.equal(panel.inert, false);
  assert.equal(moving(), "slide");
});

test("a close cut short by a redraw is finished by the new page's drawer", async (t) => {
  const { motion, createDrawerMotion, panel, backdrop, DRAWER_MS } = await setup(t);
  const redrawn = new panel.constructor("aside");
  const again = createDrawerMotion(redrawn, backdrop, { side: -1 });
  again.resume();
  assert.equal(redrawn.getAttribute("data-drawer-motion"), null, "nothing was closing");

  motion.slide(false, () => {});
  motion.dispose();
  again.resume();
  assert.equal(redrawn.getAttribute("data-drawer-motion"), "slide");
  assert.equal(redrawn.inert, true);
  assert.match(redrawn.style.transitionDelay, /^-[\d.e-]+ms$/);
  t.mock.timers.tick(DRAWER_MS.close + 100);
  assert.equal(redrawn.getAttribute("data-drawer-motion"), null);
});
