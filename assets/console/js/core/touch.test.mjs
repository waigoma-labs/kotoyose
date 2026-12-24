import assert from "node:assert/strict";
import { test } from "node:test";
import { isTouchInput, openingFocus } from "./touch.js";

const env = (matching) => ({ matchMedia: (query) => ({ matches: query === matching }) });

test("only a coarse primary pointer counts as touch input", () => {
  assert.equal(isTouchInput(env("(pointer: coarse)")), true);
  assert.equal(isTouchInput(env("(pointer: fine)")), false);
  // A PC with a touch screen: the coarse pointer is there, but not the main one.
  assert.equal(isTouchInput(env("(any-pointer: coarse)")), false);
  assert.equal(isTouchInput({}), false);
});

test("opening focuses the field, or the fallback on touch", () => {
  const field = {};
  const frame = {};
  assert.equal(openingFocus(field, frame, env("(pointer: fine)")), field);
  assert.equal(openingFocus(field, frame, env("(pointer: coarse)")), frame);
  assert.equal(openingFocus(field, undefined, env("(pointer: coarse)")), null);
});
