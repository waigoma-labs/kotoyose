// The question card: renders a permission request that carries `questions` (Claude AskUserQuestion, Codex
// requestUserInput) where an approval card would be. Pure view; it reports the decision through `onDecide` and never
// calls the API itself. The answer rules live in question-card-model.js.

import { dot } from "../../components/badge.js";
import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import {
  ANSWER_TEXT_MAX, QUESTION_DECISION, allAnswered, answerBody, decidedSummary, emptyAnswerState, isAnswered,
  questionsOf, setOtherText, toggleOption, toggleOther,
} from "./question-card-model.js";

let cardSeq = 0;

function optionRow(question, groupName, option, onToggle) {
  const input = el("input", { type: question.multi ? "checkbox" : "radio", name: groupName, value: option.label });
  input.addEventListener("change", () => onToggle(option.label, input));
  const row = el("label", { class: "chat-question-option" }, input,
    el("span", { class: "chat-question-option-text" },
      el("span", { class: "chat-question-option-label" }, option.label),
      option.description ? el("span", { class: "chat-question-option-desc small muted" }, option.description) : null));
  return { row, input };
}

function questionBlock(question, groupName, getState, setState, onChange) {
  const text = el("input", {
    class: "input chat-question-text-input", type: question.secret ? "password" : "text", maxlength: ANSWER_TEXT_MAX,
    autocomplete: question.secret ? "off" : null,
    "aria-label": question.options.length ? t`Other answer: ${question.question}` : question.question,
  });
  const inputs = new Map();
  let otherInput = null;

  const syncInputs = () => {
    const state = getState();
    for (const [label, input] of inputs) input.checked = state.picked.includes(label);
    if (otherInput) otherInput.checked = state.other;
  };
  const rows = question.options.map((option) => {
    const { row, input } = optionRow(question, groupName, option, (label) => {
      setState(toggleOption(question, getState(), label));
      syncInputs();
      onChange();
    });
    inputs.set(option.label, input);
    return row;
  });
  if (question.options.length && question.allowOther) {
    const other = el("input", { type: question.multi ? "checkbox" : "radio", name: groupName, value: "" });
    other.addEventListener("change", () => {
      setState(toggleOther(question, getState()));
      syncInputs();
      onChange();
    });
    otherInput = other;
    // The answer box sits inside the Other row, under its label.
    rows.push(el("div", { class: "chat-question-option chat-question-option--other" },
      el("label", { class: "chat-question-other-head" }, other,
        el("span", { class: "chat-question-option-text" }, el("span", { class: "chat-question-option-label" }, t("Other")))),
      text));
  }
  text.addEventListener("input", () => {
    // Typing an answer chooses Other, so the text counts without a second click.
    let next = setOtherText(getState(), text.value);
    if (!next.other && otherInput) next = toggleOther(question, next);
    setState(next);
    syncInputs();
    onChange();
  });

  return el("div", { class: "chat-question-item", role: "group", "aria-label": question.header || question.question },
    question.header ? el("span", { class: "chat-question-header small muted" }, question.header) : null,
    el("p", { class: "chat-question-prompt" }, question.question),
    rows.length ? el("div", { class: "chat-question-options", role: question.multi ? "group" : "radiogroup", "aria-label": question.question }, rows) : null,
    rows.length ? null : text);
}

/**
 * Several questions show one at a time: a step per question (✓ once answered) and ‹ / › buttons, so the card does not
 * grow down the page. Every answer is kept while moving between steps. The main button reads Next until the last
 * question (it needs the shown question answered), then Submit (it needs all of them).
 */
function buildPager(questions, blocks, getStates, onPage) {
  let current = 0;
  let busy = false;
  const back = el("button", { type: "button", class: "btn btn-sm chat-question-page", "aria-label": t("Previous question"), title: t("Previous question") }, icon("chevron-left", { size: 16 }));
  const next = el("button", { type: "button", class: "btn btn-sm chat-question-page", "aria-label": t("Next question"), title: t("Next question") }, icon("chevron-right", { size: 16 }));
  const count = el("span", { class: "chat-question-count small muted", "aria-live": "polite" });
  const steps = questions.map((question, index) => {
    const mark = el("span", { class: "chat-question-step-mark", "aria-hidden": "true" }, "✓");
    const step = el("button", { type: "button", class: "chat-question-step", role: "tab" },
      mark, el("span", { class: "chat-question-step-label" }, question.header || t`Question ${index + 1}`));
    step.addEventListener("click", () => show(index));
    return { step, mark };
  });

  function sync() {
    const states = getStates();
    blocks.forEach((block, index) => { block.hidden = index !== current; });
    steps.forEach(({ step, mark }, index) => {
      const answered = isAnswered(questions[index], states[questions[index].id]);
      step.classList.toggle("is-current", index === current);
      step.classList.toggle("is-answered", answered);
      step.setAttribute("aria-selected", index === current ? "true" : "false");
      step.setAttribute("aria-label", `${questions[index].header || t`Question ${index + 1}`}${answered ? t(" (answered)") : ""}`);
      step.disabled = busy;
      mark.hidden = !answered;
    });
    back.disabled = busy || current === 0;
    next.disabled = busy;
    next.hidden = current === questions.length - 1;
    count.textContent = `${current + 1} / ${questions.length}`;
  }
  function show(index) {
    current = Math.max(0, Math.min(questions.length - 1, index));
    sync();
    onPage();
  }
  back.addEventListener("click", () => show(current - 1));
  next.addEventListener("click", () => show(current + 1));
  sync();
  return {
    steps: el("div", { class: "chat-question-steps", role: "tablist", "aria-label": t("Questions") }, steps.map((s) => s.step)),
    nav: el("div", { class: "chat-question-nav" }, back, count, next),
    sync,
    show,
    get current() { return current; },
    get isLast() { return current === questions.length - 1; },
    setBusy(value) { busy = value; sync(); },
  };
}

/**
 * @param {object} ev the permission request (`request_id`, `questions`, optional `decision` and `answers`)
 * @param {(requestId: string, decision: string, answers?: object) => Promise<unknown>} onDecide
 */
export function buildQuestionCard(ev, onDecide) {
  const questions = questionsOf(ev);
  const states = emptyAnswerState(questions);
  const seq = ++cardSeq;

  const status = el("span", { class: "small muted", "aria-live": "polite" });
  const submit = el("button", { type: "button", class: "btn btn-sm btn-primary", disabled: true }, t("Submit"));
  const skip = el("button", { type: "button", class: "btn btn-sm btn-quiet-danger" }, t("Skip"));
  const buttons = [submit, skip];
  const headChip = el("span", { class: "chip chip-state" }, dot("warning"), t("Question"));
  const blocks = questions.map((question) => questionBlock(
    question, `chat-question-${seq}-${question.id}`,
    () => states[question.id], (next) => { states[question.id] = next; }, syncSubmit));
  const list = el("fieldset", { class: "chat-question-list" }, blocks);
  const pager = questions.length > 1 ? buildPager(questions, blocks, () => states, () => syncSubmit()) : null;
  const actions = el("div", { class: "chat-approval-actions" }, pager?.nav, buttons, status);
  const card = el("div", { class: "chat-approval chat-question", role: "region", "aria-label": t("Question from the agent") },
    el("div", { class: "chat-approval-head" }, headChip, pager?.steps),
    list,
    actions);

  let submitting = false;
  function syncSubmit() {
    const paging = pager && !pager.isLast;
    submit.textContent = paging ? t("Next") : t("Submit");
    const ready = paging
      ? isAnswered(questions[pager.current], states[questions[pager.current].id])
      : allAnswered(questions, states);
    submit.disabled = submitting || !ready;
    pager?.sync();
  }

  let decided = false;
  function applyDecision(decision, answers) {
    if (!decision || decided) return;
    decided = true;
    const answered = decision === QUESTION_DECISION.ANSWER;
    card.classList.remove("is-allowed", "is-rejected", "is-decided");
    card.classList.add(answered ? "is-allowed" : "is-decided");
    const headline = answered ? t("Answered") : decision === QUESTION_DECISION.SKIP ? t("Skipped") : t("Decided");
    headChip.replaceChildren(dot(answered ? "positive" : ""), headline);
    status.className = "small muted";
    status.textContent = decidedSummary(questions, decision, answers);
    card.replaceChildren(el("div", { class: "chat-approval-head" }, headChip), el("p", { class: "chat-question-summary small" }, status.textContent));
  }

  async function decide(decision, answers) {
    submitting = true;
    list.disabled = true;
    for (const button of buttons) button.disabled = true;
    pager?.setBusy(true);
    status.className = "small muted";
    status.textContent = t("Submitting…");
    try {
      await onDecide(ev.request_id, decision, answers);
      applyDecision(decision, answers);
    } catch (err) {
      submitting = false;
      list.disabled = false;
      skip.disabled = false;
      pager?.setBusy(false);
      syncSubmit();
      status.className = "error";
      status.textContent = err.message;
    }
  }

  submit.addEventListener("click", () => {
    if (pager && !pager.isLast) return pager.show(pager.current + 1);
    const body = answerBody(questions, states);
    return decide(body.decision, body.answers);
  });
  skip.addEventListener("click", () => decide(QUESTION_DECISION.SKIP));
  syncSubmit();

  if (ev.decision) applyDecision(ev.decision, ev.answers);
  card.syncDecision = applyDecision;
  return card;
}
