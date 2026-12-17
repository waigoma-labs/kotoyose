import assert from "node:assert/strict";
import { test } from "node:test";
import {
  allAnswered, answerBody, decidedSummary, emptyAnswerState, isAnswered, isQuestionApproval, questionsOf, setOtherText,
  toggleOption, toggleOther,
} from "./question-card-model.js";

const frame = {
  request_id: "req-q", options: ["answer", "reject_once"],
  questions: [
    { id: "stack", header: "Stack", question: "Which stack?", options: [{ label: "Rust", description: "Fast" }, { label: "Go" }], allow_other: true },
    { id: "extras", header: "Extras", question: "Which extras?", multi_select: true, options: [{ label: "Docs" }, { label: "CI" }] },
    { id: "token", header: "Token", question: "Paste the token", is_secret: true },
  ],
};

test("a permission request with questions is parsed; a plain approval is not a question", () => {
  const questions = questionsOf(frame);
  assert.equal(questions.length, 3);
  assert.deepEqual(questions[0], {
    id: "stack", header: "Stack", question: "Which stack?",
    options: [{ label: "Rust", description: "Fast" }, { label: "Go", description: "" }], multi: false, allowOther: true, secret: false,
  });
  assert.equal(questions[1].multi, true);
  assert.equal(questions[1].allowOther, false);
  assert.equal(questions[2].allowOther, true, "a question without options is free text");
  assert.equal(questions[2].secret, true);
  assert.equal(isQuestionApproval(frame), true);
  assert.equal(isQuestionApproval({ request_id: "r", title: "Run" }), false);
  assert.equal(isQuestionApproval({ questions: [] }), false);
  assert.deepEqual(questionsOf({ questions: [{ question: "no id" }] }), []);
});

test("answers are complete once every question has its answer", () => {
  const questions = questionsOf(frame);
  const states = emptyAnswerState(questions);
  assert.equal(allAnswered(questions, states), false);
  states.stack = toggleOption(questions[0], states.stack, "Rust");
  states.extras = toggleOption(questions[1], states.extras, "Docs");
  assert.equal(allAnswered(questions, states), false, "the token is still empty");
  states.token = setOtherText(states.token, "  s3cret  ");
  assert.equal(allAnswered(questions, states), true);
  states.extras = toggleOption(questions[1], states.extras, "Docs");
  assert.equal(isAnswered(questions[1], states.extras), false, "a multi-select needs at least one choice");
});

test("single select keeps one choice and Other needs its text", () => {
  const [stack] = questionsOf(frame);
  let state = emptyAnswerState([stack]).stack;
  state = toggleOption(stack, state, "Rust");
  state = toggleOption(stack, state, "Go");
  assert.deepEqual(state.picked, ["Go"]);
  state = toggleOther(stack, state);
  assert.deepEqual(state.picked, []);
  assert.equal(isAnswered(stack, state), false, "Other is chosen but empty");
  state = setOtherText(state, "Zig");
  assert.equal(isAnswered(stack, state), true);
  assert.equal(setOtherText(state, "x".repeat(3000)).text.length, 2000);
});

test("the request body carries labels in option order and free text last", () => {
  const questions = questionsOf(frame);
  const states = emptyAnswerState(questions);
  states.stack = setOtherText(toggleOther(questions[0], states.stack), " Zig ");
  states.extras = toggleOption(questions[1], toggleOption(questions[1], states.extras, "CI"), "Docs");
  states.token = setOtherText(states.token, "abc");
  assert.deepEqual(answerBody(questions, states), {
    decision: "answer", answers: { stack: ["Zig"], extras: ["Docs", "CI"], token: ["abc"] },
  });
  const multiOther = { ...questions[1], allowOther: true };
  let state = toggleOption(multiOther, emptyAnswerState([multiOther]).extras, "CI");
  state = setOtherText(toggleOther(multiOther, state), "Lint");
  assert.deepEqual(answerBody([multiOther], { extras: state }).answers, { extras: ["CI", "Lint"] });
});

test("the decided summary names the answers, masks secrets and says Skipped", () => {
  const questions = questionsOf(frame);
  const answers = { stack: ["Rust"], extras: ["Docs", "CI"], token: ["abc"] };
  assert.equal(decidedSummary(questions, "answer", answers), "Answered: Stack: Rust; Extras: Docs, CI; Token: ••••");
  assert.equal(decidedSummary(questions, "reject_once"), "Skipped");
  assert.equal(decidedSummary(questions, "decided"), "Decided", "an outcome that is not known stays neutral");
  assert.equal(decidedSummary(questions, "answer"), "Answered", "an answer replayed without its text");
});
