import assert from "node:assert/strict";
import { test } from "node:test";
import { DEFAULT_ALIAS_KEY, loadDefaultAlias, saveDefaultAlias } from "./chat-preferences.js";

const memory = () => {
  const map = new Map();
  return { getItem: (k) => map.get(k) ?? null, setItem: (k, v) => map.set(k, String(v)), removeItem: (k) => map.delete(k) };
};

test("the default alias round-trips and None removes it", () => {
  const storage = memory();
  assert.equal(loadDefaultAlias(storage), null);
  assert.equal(saveDefaultAlias("calm", storage), true);
  assert.equal(storage.getItem(DEFAULT_ALIAS_KEY), "calm");
  assert.equal(loadDefaultAlias(storage), "calm");
  assert.equal(saveDefaultAlias(null, storage), true);
  assert.equal(loadDefaultAlias(storage), null);
});

test("a storage that throws gives no default alias and does not crash", () => {
  const broken = { getItem() { throw new Error("denied"); }, setItem() { throw new Error("full"); }, removeItem() { throw new Error("full"); } };
  assert.equal(loadDefaultAlias(broken), null);
  assert.equal(saveDefaultAlias("calm", broken), false);
  assert.equal(saveDefaultAlias(null, broken), false);
});
