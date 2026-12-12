import assert from "node:assert/strict";
import { test } from "node:test";
import { runSummary } from "./focus-summary.js";

const catalog = { default_preset: "read-only", places: [{ name: "local", cwd: "/workspace" }] };

test("the folder is named as the folder chip names it, joined to the approval with a dot", () => {
  assert.equal(runSummary({ folder: "~/programming", approval: "ask-all" }, catalog), "programming · Ask all");
});

test("an unset approval reads as the catalog's default preset", () => {
  assert.equal(runSummary({ folder: "/srv" }, catalog), "srv · Read only");
});

test("without a folder the place's cwd stands in, and without either the place name", () => {
  assert.equal(runSummary({ place: "local", approval: "full" }, catalog), "workspace · Full");

  assert.equal(runSummary({ place: "win", approval: "full" }, catalog), "win · Full");
});
