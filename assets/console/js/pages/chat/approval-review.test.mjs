// The "Judge: …" / "Parent: …" lines on an approval card. Texts are small; the card itself is not walked.

import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";

installFakeDom();
const { buildReviewNotes, reviewLines } = await import("./approval-review.js");
const { buildPendingCard } = await import("./timeline.js");

test("each note becomes a Judge / Parent line, with the outcome kept for styling", () => {
  const lines = reviewLines([
    { stage: "judge", outcome: "unsure", text: "unsure — the command writes outside the repo" },
    { stage: "parent", outcome: "no_answer", text: "no answer" },
  ]);
  assert.deepEqual(lines.map((line) => [line.label, line.outcome, line.text]), [
    ["Judge", "unsure", "unsure — the command writes outside the repo"],
    ["Parent", "no_answer", "no answer"],
  ]);
});

test("a note with no text falls back to words for its outcome; unknown outcomes stay neutral; unknown stages are skipped", () => {
  const lines = reviewLines([
    { stage: "judge", outcome: "not_asked", text: "" },
    { stage: "judge", outcome: "from-the-future", text: "something new" },
    { stage: "other", outcome: "unsure", text: "x" },
    null,
    { stage: "parent" },
  ]);
  assert.deepEqual(lines.map((line) => [line.label, line.outcome, line.text]), [
    ["Judge", "not_asked", "not asked"],
    ["Judge", "unknown", "something new"],
    ["Parent", "unknown", "no detail"],
  ]);
  assert.deepEqual(reviewLines(undefined), []);
  assert.deepEqual(reviewLines("nope"), []);
});

test("long reasons are cut and at most four notes show", () => {
  const long = "x".repeat(1000);
  const lines = reviewLines(Array.from({ length: 6 }, () => ({ stage: "judge", outcome: "unsure", text: long })));
  assert.equal(lines.length, 4);
  assert.equal(Array.from(lines[0].text).length, 301);
});

test("no notes means no node, so a plain approval card is unchanged", () => {
  assert.equal(buildReviewNotes(undefined), null);
  assert.equal(buildReviewNotes([]), null);
  const plain = buildPendingCard({ request_id: "r1", title: "Run ls", tool_kind: "execute" }, async () => {});
  assert.equal(plain.all("div").some((node) => node.className === "chat-approval-reviews"), false);
});

test("a reason is shown as text: markup in it is never interpreted", () => {
  const evil = `unsure — <img src=x onerror="alert(1)"><script>boom()</script> &amp;`;
  const card = buildPendingCard({
    request_id: "r1", title: "Run ls", tool_kind: "execute",
    review: [{ stage: "judge", outcome: "unsure", text: evil }],
  }, async () => {});
  assert.equal(card.all("img").length, 0);
  assert.equal(card.all("script").length, 0);
  const line = card.all("p").find((node) => node.className.includes("chat-approval-review"));
  assert.equal(line.textContent, `Judge: ${evil}`);
  assert.match(line.className, /is-unsure/);
  assert.match(line.getAttribute("title"), /did not decide/);
});

test("the notes sit between the title and the buttons", () => {
  const card = buildPendingCard({
    request_id: "r1", title: "Run ls", review: [{ stage: "judge", outcome: "unsure", text: "unsure" }, { stage: "parent", outcome: "no_answer", text: "no answer" }],
  }, async () => {});
  const texts = card.all("p").map((node) => node.textContent);
  assert.deepEqual(texts.slice(0, 3), ["Run ls", "Judge: unsure", "Parent: no answer"]);
});
