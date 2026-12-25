import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { ACCEPTED, GATED, closingIssues, decide } from "../.github/scripts/contribution-gate.mjs";

const labels = (...names) => names.map((name) => ({ name }));
const accepted = { state: "open", labels: labels(ACCEPTED) };
const open = { state: "open", labels: [] };
const gated = { state: "closed", merged: false, labels: labels(GATED) };

test("reads the issues a description closes, not the template's hints", () => {
  assert.deepEqual(closingIssues("Fixes #12, closes: #3 and resolves #12"), [12, 3]);
  assert.deepEqual(closingIssues("See #4. <!-- Fixes #5 --> prefix #6"), []);
  assert.deepEqual(closingIssues(null), []);
  const template = readFileSync(new URL("../.github/PULL_REQUEST_TEMPLATE.md", import.meta.url), "utf8");
  assert.deepEqual(closingIssues(template), []);
  assert.deepEqual(closingIssues(template.replace("Fixes #", "Fixes #7")), [7]);
});

test("an outside pull request needs an open accepted issue", () => {
  const of = (...issues) => decide({ pull: open, permission: "read", issues });
  assert.equal(of(), "close");
  assert.equal(of({ state: "open", labels: labels("bug") }), "close");
  assert.equal(of({ ...accepted, state: "closed" }), "close");
  assert.equal(of({ ...accepted, pull_request: {} }), "close");
  assert.equal(of(accepted), null);
});

test("maintainers, and pull requests a maintainer labeled, pass", () => {
  for (const permission of ["admin", "maintain", "write"]) assert.equal(decide({ pull: open, permission, issues: [] }), null);
  assert.equal(decide({ pull: { state: "open", labels: labels(ACCEPTED) }, permission: "read", issues: [] }), null);
});

test("only what the gate closed is reopened", () => {
  const edited = (pull) => decide({ pull, permission: "read", issues: [accepted] });
  assert.equal(edited(gated), "reopen");
  assert.equal(edited({ ...gated, labels: [] }), null);
  assert.equal(edited({ ...gated, merged: true }), null);
  assert.equal(decide({ pull: gated, permission: "read", issues: [] }), null);
});

test("the workflow never checks out the pull request", () => {
  const workflow = readFileSync(new URL("../.github/workflows/contribution-gate.yml", import.meta.url), "utf8");
  assert.match(workflow, /ref: \$\{\{ github\.event\.repository\.default_branch \}\}/);
  assert.doesNotMatch(workflow, /pull_request\.head|head_ref|refs\/pull/);
});
