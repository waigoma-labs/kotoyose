import assert from "node:assert/strict";
import test from "node:test";
import { requestFork, takeFork } from "./fork-intent.js";

test("a fork request is taken once, only by its conversation and only while fresh", () => {
  requestFork("a", 1000);
  assert.equal(takeFork("b", 1500), false);
  assert.equal(takeFork("a", 1500), false, "a request for another conversation is dropped too");
  requestFork("a", 1000);
  assert.equal(takeFork("a", 1500), true);
  assert.equal(takeFork("a", 1500), false);
  requestFork("a", 1000);
  assert.equal(takeFork("a", 1000 + 31_000), false);
});
