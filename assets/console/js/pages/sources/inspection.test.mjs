// The safety check's wording: what may be called clean, and what is shown when the check is incomplete.
import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";

installFakeDom();
const { inspectionBadge, inspectionDetails } = await import("./inspection.js");
const { el } = await import("../../core/dom.js");
const textOf = (nodes) => el("div", {}, nodes).textContent;

test("only a complete check by a model is called clean", () => {
  assert.equal(inspectionBadge({ risk: "low", gap: null }).label, "No problems found");
  for (const gap of ["truncated", "timeout", "other"]) {
    assert.equal(inspectionBadge({ risk: "low", gap }).label, "Not fully checked");
  }
  assert.equal(inspectionBadge({ risk: "low", gap: "no_model" }).label, "Not checked by AI");
  assert.equal(inspectionBadge(null).label, "Not checked");
  assert.equal(inspectionBadge({ risk: "low", gap: "no_model" }, { checking: true }).label, "Checking…");
  assert.equal(inspectionBadge({ risk: "danger", gap: "no_model" }, { checking: true }).label, "Dangerous");
});

test("findings name the file and line, and a failed check can be repeated", () => {
  let retried = 0;
  const nodes = inspectionDetails({
    risk: "danger", gap: "timeout",
    findings: [{ risk: "danger", by: "rule", file: "run.sh", line: 3, text: "Runs hidden code" }],
  }, { model: "haiku", onCheck: () => { retried += 1; } });
  assert.match(textOf(nodes), /Runs hidden code.*run\.sh, line 3.*did not answer in time/);
  el("div", {}, nodes).all("button")[0].click();
  assert.equal(retried, 1);
});

test("before it sends anything, the AI check says where to and how many calls", () => {
  const rules = { risk: "low", gap: "no_model", findings: [] };
  const nodes = inspectionDetails(rules, { model: "haiku", calls: 2, onCheck: () => {} });
  assert.match(textOf(nodes), /Check with AI.*Sends the files to haiku · 2 calls/);
  assert.doesNotMatch(textOf(nodes), /Not read by AI/, "the chip says so already");
  const none = inspectionDetails(rules, { onCheck: () => {} });
  assert.equal(el("div", {}, none).all("button").length, 0);
  assert.match(textOf(none), /Choose a model/);
  const done = { risk: "low", gap: null, model: "haiku", findings: [] };
  assert.doesNotMatch(textOf(inspectionDetails(done, { model: "haiku", onCheck: () => {} })), /Check again/);
  assert.match(textOf(inspectionDetails(done, { model: "haiku", repeat: true, onCheck: () => {} })), /Check again/);
});
