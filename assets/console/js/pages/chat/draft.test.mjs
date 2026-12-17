import assert from "node:assert/strict";
import { test } from "node:test";
import { validDraftSelection } from "./draft.js";

const catalog = {
  places: [{ name: "host" }],
  aliases: [{ name: "calm" }],
  models: [{ model_ref: "m/a", places: { host: { connection: "c1" } }, connections: [{ name: "c1", places: ["host"] }] }],
};
const fallback = { mode: "compose", alias: null, model: "m/a", place: "host", connection: null, project: null };

test("a_usable_selection_is_kept", () => {
  const saved = { ...fallback, connection: "c1", project: "work" };
  assert.deepEqual(validDraftSelection(saved, fallback, catalog), saved);
});

test("a_missing_alias_falls_back_but_keeps_the_project", () => {
  const saved = { ...fallback, mode: "alias", alias: "gone", project: "work" };
  assert.deepEqual(validDraftSelection(saved, fallback, catalog), { ...fallback, project: "work" });
});

test("a_missing_model_falls_back_but_keeps_the_project", () => {
  const saved = { ...fallback, model: "m/gone", project: "work" };
  assert.deepEqual(validDraftSelection(saved, fallback, catalog), { ...fallback, project: "work" });
});

test("a_missing_connection_becomes_null", () => {
  const saved = { ...fallback, connection: "gone" };
  assert.equal(validDraftSelection(saved, fallback, catalog).connection, null);
});
