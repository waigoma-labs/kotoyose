import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";
import { buildQuestionCard } from "./question-card.js";
import { buildPendingCard } from "./timeline.js";

installFakeDom();

const request = (extra = {}) => ({
  request_id: "req-1", options: ["answer", "reject_once"],
  questions: [
    { id: "stack", header: "Stack", question: "Which stack?", options: [{ label: "Rust", description: "Fast" }, { label: "Go" }], allow_other: true },
    { id: "token", header: "Token", question: "Paste the token", is_secret: true },
  ],
  ...extra,
});
const button = (card, label) => card.all("button").find((node) => node.textContent === label);
const pageButton = (card, label) => card.all("button").find((node) => node.getAttribute("aria-label") === label);
const choose = async (input) => { input.checked = true; await input.fire("change"); };
const type = async (input, value) => { input.value = value; await input.fire("input"); };
const lastPage = async (card) => {
  for (let next = pageButton(card, "Next question"); next && !next.hidden; next = pageButton(card, "Next question")) await next.fire("click");
};

test("the card shows header, question, options with descriptions, Other and a password input for a secret", () => {
  const card = buildQuestionCard(request(), async () => {});
  const text = card.textContent;
  for (const part of ["Stack", "Which stack?", "Rust", "Fast", "Go", "Other", "Paste the token"]) assert.ok(text.includes(part), part);
  const inputs = card.all("input");
  assert.deepEqual(inputs.map((node) => node.getAttribute("type")), ["radio", "radio", "radio", "text", "password"]);
  assert.equal(inputs.at(-1).getAttribute("maxlength"), "2000");
  assert.equal(button(card, "Next").disabled, true);
});

test("Submit enables when every question is answered and posts the answers", async () => {
  const calls = [];
  const card = buildQuestionCard(request(), async (...args) => { calls.push(args); });
  const [rust, , , , token] = card.all("input");
  assert.equal(button(card, "Submit"), undefined, "Submit waits for the last question");
  assert.equal(button(card, "Next").disabled, true, "Next waits for the shown question");
  await choose(rust);
  assert.equal(button(card, "Next").disabled, false);
  await button(card, "Next").fire("click");
  assert.equal(button(card, "Next"), undefined);
  assert.equal(button(card, "Submit").disabled, true);
  await type(token, "abc");
  assert.equal(button(card, "Submit").disabled, false);
  await button(card, "Submit").fire("click");
  assert.deepEqual(calls, [["req-1", "answer", { stack: ["Rust"], token: ["abc"] }]]);
  assert.equal(card.textContent.includes("Answered: Stack: Rust; Token: ••••"), true);
  assert.equal(button(card, "Submit"), undefined, "a decided card is read-only");
});

test("a 422 message is shown on the card and the answers stay editable", async () => {
  let fail = true;
  const card = buildQuestionCard(request(), async () => { if (fail) throw new Error("question stack takes exactly one answer"); });
  const inputs = card.all("input");
  await choose(inputs[1]);
  await type(inputs[4], "abc");
  await lastPage(card);
  await button(card, "Submit").fire("click");
  assert.ok(card.textContent.includes("question stack takes exactly one answer"));
  assert.equal(button(card, "Submit").disabled, false);
  assert.equal(button(card, "Skip").disabled, false);
  fail = false;
  await button(card, "Submit").fire("click");
  assert.ok(card.textContent.includes("Answered: Stack: Go"));
});

test("typing in Other chooses it, and Skip posts reject_once", async () => {
  const calls = [];
  const card = buildQuestionCard(request(), async (...args) => { calls.push(args); });
  const inputs = card.all("input");
  await type(inputs[3], "Zig");
  assert.equal(inputs[2].checked, true, "the Other choice is on");
  await type(inputs[4], "t");
  await lastPage(card);
  await button(card, "Submit").fire("click");
  assert.deepEqual(calls[0], ["req-1", "answer", { stack: ["Zig"], token: ["t"] }]);

  const skipCalls = [];
  const skipped = buildQuestionCard(request({ request_id: "req-2" }), async (...args) => { skipCalls.push(args); });
  await button(skipped, "Skip").fire("click");
  assert.deepEqual(skipCalls, [["req-2", "reject_once", undefined]]);
  assert.ok(skipped.textContent.includes("Skipped"));
});

test("a decision synced from the store collapses the card", () => {
  const card = buildQuestionCard(request(), async () => {});
  card.syncDecision("answer", { stack: ["Go"], token: ["x"] });
  assert.ok(card.textContent.includes("Answered: Stack: Go; Token: ••••"));
  assert.equal(card.all("button").length, 0);
});

test("buildPendingCard keeps the approval card for requests without questions", () => {
  const approval = buildPendingCard({ request_id: "r", title: "Run build" }, async () => {});
  assert.deepEqual(approval.all("button").map((node) => node.textContent), ["Allow once", "Allow for this session", "Reject once"]);
  assert.ok(!approval.className.includes("chat-question"));
  const question = buildPendingCard(request(), async () => {});
  assert.ok(question.className.includes("chat-question"));
});

test("while an answer is in flight Submit stays disabled even when inputs change", async () => {
  let release;
  const card = buildQuestionCard(request(), () => new Promise((resolve) => { release = resolve; }));
  const inputs = card.all("input");
  await choose(inputs[0]);
  await type(inputs[4], "abc");
  await lastPage(card);
  const pending = button(card, "Submit").fire("click");
  await type(inputs[4], "abcd");
  assert.equal(button(card, "Submit").disabled, true);
  release();
  await pending;
  assert.ok(card.textContent.includes("Answered"));
});

test("an unknown outcome shows a neutral Decided, not Answered", () => {
  const card = buildQuestionCard(request(), async () => {});
  card.syncDecision("decided");
  assert.ok(card.textContent.includes("Decided"));
  assert.ok(!card.textContent.includes("Answered"));
  assert.ok(card.classList.contains("is-decided"));
});

test("several questions show one at a time with steps and ‹ / › buttons, and keep every answer", async () => {
  const calls = [];
  const card = buildQuestionCard(request(), async (...args) => { calls.push(args); });
  const items = card.all("div").filter((node) => node.className.includes("chat-question-item"));
  const steps = card.all("button").filter((node) => node.className.includes("chat-question-step"));
  assert.equal(items.length, 2);
  assert.deepEqual(items.map((node) => node.hidden), [false, true], "only the first question shows");
  assert.equal(steps.length, 2);
  assert.equal(pageButton(card, "Previous question").disabled, true);
  assert.ok(card.textContent.includes("1 / 2"));

  const [rust, , , , token] = card.all("input");
  await choose(rust);
  assert.ok(steps[0].classList.contains("is-answered"), "an answered step is marked");
  await pageButton(card, "Next question").fire("click");
  assert.deepEqual(items.map((node) => node.hidden), [true, false]);
  assert.equal(pageButton(card, "Next question").hidden, true, "Next hides on the last question");
  assert.equal(button(card, "Submit").disabled, true, "Submit still waits for every answer");
  await type(token, "abc");
  await steps[0].fire("click");
  assert.deepEqual(items.map((node) => node.hidden), [false, true], "a step jumps to its question");
  assert.equal(rust.checked, true, "answers stay while moving");
  assert.equal(button(card, "Submit"), undefined, "Submit shows only on the last question");
  await steps[1].fire("click");
  await button(card, "Submit").fire("click");
  assert.deepEqual(calls, [["req-1", "answer", { stack: ["Rust"], token: ["abc"] }]]);
});

test("a single question shows no steps or page buttons", () => {
  const card = buildQuestionCard(request({ questions: [request().questions[0]] }), async () => {});
  assert.equal(card.all("button").some((node) => node.className.includes("chat-question-step")), false);
  assert.equal(pageButton(card, "Next question"), undefined);
  assert.equal(pageButton(card, "Previous question"), undefined);
});
