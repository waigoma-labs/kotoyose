// The safety check's wording: what may be called clean, and what is shown when the check is incomplete.
import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";

installFakeDom();
const { inspectionBadge, inspectionDetails, runCheck } = await import("./inspection.js");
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

const file = (path, chars, ranges = [[0, chars]]) => ({ path, bytes: chars, chars, ranges });
const partial = {
  risk: "low", gap: "truncated", model: "haiku", findings: [],
  coverage: { files: 9, unread: [file("a.md", 2048, [[1024, 2048]]), file("b.md", 10), file("c.md", 20), file("big.json", 1024 * 1024)] },
  next: [
    { scope: "rest", files: 3, calls: 6, total_calls: 6 },
    { scope: "large", files: 1, calls: 8, total_calls: 28 },
  ],
};

test("a partial check names what was not read and offers only the next step", () => {
  const asked = [];
  const root = el("div", {}, inspectionDetails(partial, { model: "haiku", onCheck: (step) => asked.push(step) }));
  assert.match(root.textContent, /Read 5 of 9 files with haiku\./);
  assert.match(root.textContent, /4 files not read · 1\.0 MiB.*big\.json.*a\.md2 KiB · partly read.*c\.md20 B/);
  assert.doesNotMatch(root.textContent, /b\.md/, "a long list is folded");
  root.all("button").find((button) => button.textContent === "Show all 4").click();
  assert.match(root.textContent, /b\.md/);
  assert.match(root.textContent, /Check the restSends 3 files to haiku · 6 calls$/);
  root.all("button").at(-1).click();
  assert.deepEqual(asked, [partial.next[0]]);
});

test("large files are asked for separately, one part at a time", () => {
  const large = { ...partial, coverage: { files: 9, unread: [file("big.json", 1024 * 1024)] }, next: [partial.next[1]] };
  const text = textOf(inspectionDetails(large, { model: "haiku", onCheck: () => {} }));
  assert.match(text, /1 large file not read/);
  assert.match(text, /Check large filesSends the next part to haiku · 8 of 28 calls/);
});

test("a failure on the way says so and still offers the rest", () => {
  const text = textOf(inspectionDetails({ ...partial, gap: "budget" }, { model: "haiku", onCheck: () => {} }));
  assert.match(text, /Hourly limit reached\. Read 5 of 9.*Check the rest/);
});

test("a partial result from before 2.7.4 can be checked again", () => {
  const old = { risk: "low", gap: "truncated", model: "haiku", findings: [] };
  assert.match(textOf(inspectionDetails(old, { model: "haiku", calls: "1–4", onCheck: () => {} })), /Too large.*Check again.*1–4 calls/);
});

test("one press makes the calls it showed, and stops at the first failure", async () => {
  const press = async (answers, step) => {
    const asks = [];
    const result = await runCheck(async (ask) => {
      asks.push(ask);
      const answer = answers.shift();
      if (!answer) throw new Error("offline");
      return { inspection: answer };
    }, step);
    return { asks, result };
  };
  const step = partial.next[0];
  const whole = await press([partial, { ...partial, gap: null }], step);
  assert.deepEqual(whole.asks, [{ scope: "rest", calls: 4 }, { scope: "rest", calls: 2 }]);
  assert.equal(whole.result.gap, null);
  assert.equal((await press([{ ...partial, gap: "budget" }], step)).asks.length, 1);
  // What was read before the connection dropped stays on the screen.
  const dropped = await press([partial], step);
  assert.deepEqual([dropped.asks.length, dropped.result], [2, { ...partial, gap: "failed" }]);
  await assert.rejects(press([], step));
  assert.deepEqual((await press([partial], null)).asks, [{}]);
});
