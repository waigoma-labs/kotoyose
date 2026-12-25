import assert from "node:assert/strict";
import { test } from "node:test";
import { FIT, clampView, maxScale, zoomAt } from "./image-zoom.js";

const box = { width: 400, height: 300 };

test("zooming keeps what is under the pointer in place", () => {
  const point = { x: 60, y: -40 };
  const once = zoomAt(FIT, 2, point);
  assert.deepEqual(once, { scale: 2, x: -60, y: 40 });
  const back = zoomAt(once, 1, point);
  assert.deepEqual([back.x, back.y], [0, 0]);
});

test("the image cannot be dragged away, and an axis that fits stays centred", () => {
  const wide = { width: 400, height: 100 };
  assert.deepEqual(clampView({ scale: 2, x: 999, y: 50 }, wide, box), { scale: 2, x: 200, y: 0 });
  assert.deepEqual(clampView({ scale: 2, x: -999, y: 0 }, wide, box), { scale: 2, x: -200, y: 0 });
  assert.deepEqual(clampView({ scale: 2, x: 30, y: 0 }, wide, box), { scale: 2, x: 30, y: 0 });
});

test("a large image zooms past its own pixels, a small one at least four times", () => {
  assert.equal(maxScale(100, 100), 4);
  assert.equal(maxScale(4000, 400), 20);
  assert.equal(maxScale(0, 0), 4);
});
