// Pure model of the question card: what a permission request with `questions` asks, which answers are complete, the
// request body the server takes, and the one-line summary of a decided card. No DOM here.

import { t } from "../../core/i18n.js";

/** The longest free-text answer the server takes (mirrors ANSWER_TEXT_MAX_CHARS). */
export const ANSWER_TEXT_MAX = 2000;

/** Decision values the question card sends. */
export const QUESTION_DECISION = Object.freeze({ ANSWER: "answer", SKIP: "reject_once" });

const SECRET_MASK = "••••";

function text(value) {
  return typeof value === "string" ? value : "";
}

function normalizeOption(option) {
  if (typeof option === "string") return option ? { label: option, description: "" } : null;
  const label = text(option?.label);
  return label ? { label, description: text(option?.description) } : null;
}

/** The questions a permission request carries, normalized; an empty list for a plain approval. */
export function questionsOf(approval) {
  if (!Array.isArray(approval?.questions)) return [];
  return approval.questions.flatMap((raw) => {
    const id = text(raw?.id);
    if (!id) return [];
    const options = (Array.isArray(raw.options) ? raw.options : []).map(normalizeOption).filter(Boolean);
    return [{
      id, header: text(raw.header), question: text(raw.question), options,
      multi: raw.multi_select === true,
      // A question without choices is always free text.
      allowOther: raw.allow_other === true || options.length === 0,
      secret: raw.is_secret === true,
    }];
  });
}

/** Whether a permission request asks questions (and so renders the question card). */
export const isQuestionApproval = (approval) => questionsOf(approval).length > 0;

/** The untouched answer state of every question: `{ [id]: { picked: [], other: false, text: "" } }`. */
export function emptyAnswerState(questions) {
  return Object.fromEntries(questions.map(({ id, options }) => [id, { picked: [], other: options.length === 0, text: "" }]));
}

/** The state after choosing or unchoosing an option. A single-select question keeps one choice (Other excluded). */
export function toggleOption(question, state, label) {
  const picked = state.picked.includes(label);
  if (!question.multi) return { picked: [label], other: false, text: state.text };
  return { ...state, picked: picked ? state.picked.filter((item) => item !== label) : [...state.picked, label] };
}

/** The state after choosing Other (its text is kept while it is unchosen). */
export function toggleOther(question, state) {
  if (!question.multi) return { picked: [], other: true, text: state.text };
  return { ...state, other: !state.other };
}

export const setOtherText = (state, value) => ({ ...state, text: String(value).slice(0, ANSWER_TEXT_MAX) });

/** The values one question sends: the picked labels in option order, then the free text. */
export function answerValues(question, state) {
  const picked = question.options.map(({ label }) => label).filter((label) => state?.picked.includes(label));
  const free = question.allowOther && state?.other ? (state.text ?? "").trim() : "";
  return free ? [...picked, free] : picked;
}

/** Whether one question has a complete answer. A chosen Other needs its text. */
export function isAnswered(question, state) {
  if (!state) return false;
  if (question.allowOther && state.other && !(state.text ?? "").trim()) return false;
  const values = answerValues(question, state);
  return question.multi ? values.length > 0 : values.length === 1;
}

/** Submit is enabled once every question is answered. */
export const allAnswered = (questions, states) => questions.length > 0
  && questions.every((question) => isAnswered(question, states[question.id]));

/** The `POST /admin/chat/approvals/{id}` body for an answer. */
export function answerBody(questions, states) {
  return {
    decision: QUESTION_DECISION.ANSWER,
    answers: Object.fromEntries(questions.map((question) => [question.id, answerValues(question, states[question.id])])),
  };
}

/** "Answered: <header>: <label>" for a decided card; "Skipped" when the questions were declined. */
export function decidedSummary(questions, decision, answers) {
  if (decision === QUESTION_DECISION.SKIP) return t("Skipped");
  if (decision !== QUESTION_DECISION.ANSWER) return t("Decided");
  if (!answers) return t("Answered");
  const parts = questions.map((question) => {
    const values = answers?.[question.id] ?? [];
    const shown = question.secret ? values.map(() => SECRET_MASK) : values;
    return `${question.header || question.question}: ${shown.join(", ")}`;
  });
  return t`Answered: ${parts.join("; ")}`;
}
