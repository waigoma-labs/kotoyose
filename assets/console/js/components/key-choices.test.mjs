import assert from "node:assert/strict";
import test from "node:test";
import { candidateConnections, candidateKey } from "./key-choices.js";

const config = { connections: { z: { auth: { keys: [{ name: "a" }, { name: "b" }] } }, m: { auth: { kind: "api_key" } } } };

test("lists connections with their key names", () => {
  assert.deepEqual(candidateConnections(config), [{ id: "m", keys: [] }, { id: "z", keys: ["a", "b"] }]);
  assert.deepEqual(candidateConnections(null), []);
});

test("sends a key only when it belongs to the chosen connection", () => {
  const list = candidateConnections(config);
  assert.equal(candidateKey(list, "z", "a"), "a");
  assert.equal(candidateKey(list, "z", "x"), undefined);
  assert.equal(candidateKey(list, "m", "a"), undefined);
  assert.equal(candidateKey(list, "", "a"), undefined);
});
