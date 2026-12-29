import assert from "node:assert/strict";
import { test } from "node:test";
import { parseMinutes, parseTurnLimit, secondsToMinutes } from "./turn-limit-model.js";

const bounds = { min: 1, max: 86400 };

test("secondsToMinutes rounds a partial minute up", () => {
  assert.equal(secondsToMinutes(3600), 60);
  assert.equal(secondsToMinutes(90), 2);
  assert.equal(secondsToMinutes(1), 1);
  assert.equal(secondsToMinutes(86400), 1440);
  assert.equal(secondsToMinutes(null), null);
  assert.equal(secondsToMinutes(0), null);
});

test("parseMinutes accepts only positive whole numbers", () => {
  assert.equal(parseMinutes(" 90 "), 90);
  for (const bad of ["", "0", "-1", "1.5", "1e3", "abc", null]) assert.equal(parseMinutes(bad), null, String(bad));
});

test("parseTurnLimit converts minutes to seconds within the bounds", () => {
  assert.deepEqual(parseTurnLimit("60", bounds), { seconds: 3600 });
  assert.deepEqual(parseTurnLimit("1440", bounds), { seconds: 86400 });
  assert.deepEqual(parseTurnLimit("1", bounds), { seconds: 60 });
  for (const bad of ["0", "1441", "x", "2.5"]) {
    assert.match(parseTurnLimit(bad, bounds).error, /from 1 to 1440/, bad);
  }
});
