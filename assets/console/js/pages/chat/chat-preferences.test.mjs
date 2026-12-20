import assert from "node:assert/strict";
import { test } from "node:test";
import {
  COLLAPSED_PROJECTS_KEY, DEFAULT_ALIAS_KEY, loadCollapsedProjects, loadDefaultAlias, saveCollapsedProjects, saveDefaultAlias,
} from "./chat-preferences.js";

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

test("collapsed projects round-trip through storage and tolerate broken or missing storage", () => {
  const data = new Map();
  const storage = { getItem: (k) => data.get(k) ?? null, setItem: (k, v) => data.set(k, v) };
  assert.deepEqual([...loadCollapsedProjects(storage)], []);
  assert.equal(saveCollapsedProjects(new Set(["work", "\u0000no-project"]), storage), true);
  assert.deepEqual(JSON.parse(data.get(COLLAPSED_PROJECTS_KEY)), ["work", "\u0000no-project"]);
  assert.deepEqual([...loadCollapsedProjects(storage)], ["work", "\u0000no-project"]);
  data.set(COLLAPSED_PROJECTS_KEY, "{not json");
  assert.deepEqual([...loadCollapsedProjects(storage)], []);
  data.set(COLLAPSED_PROJECTS_KEY, JSON.stringify(["a", 3, null, "b"]));
  assert.deepEqual([...loadCollapsedProjects(storage)], ["a", "b"]);
  const broken = { getItem() { throw new Error("denied"); }, setItem() { throw new Error("full"); } };
  assert.deepEqual([...loadCollapsedProjects(broken)], []);
  assert.equal(saveCollapsedProjects(new Set(["x"]), broken), false);
  assert.deepEqual([...loadCollapsedProjects(null)], []);
});
