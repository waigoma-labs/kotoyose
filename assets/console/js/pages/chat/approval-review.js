// 承認の要求に添える、前の段 (判断役・親 agent) の結果の表示モデルと、その小さな行。
// 理由の文は子が判断役に言わせたものでありうるので、必ず textContent で出す (HTML として解釈させない)。
// 行は「判断役・親の意見」であって Kotoyose の判定ではない。許す・断るを決めるのは利用者のまま。

import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";

const STAGE_LABELS = Object.freeze({ judge: t("Judge"), parent: t("Parent") });
const OUTCOME_FALLBACKS = Object.freeze({
  unsure: t("unsure"),
  not_applied: t("answer not applied"),
  unavailable: t("unavailable"),
  not_asked: t("not asked"),
  no_answer: t("no answer"),
});
const MAX_NOTES = 4;
const MAX_TEXT_CHARS = 300;

/** `review` ([{stage, text, outcome}]) を行のモデルにする。判らない段は出さず、判らない outcome は文のまま中立で出す。 */
export function reviewLines(review) {
  if (!Array.isArray(review)) return [];
  const lines = [];
  for (const note of review) {
    const label = typeof note?.stage === "string" ? STAGE_LABELS[note.stage] : null;
    if (!label) continue;
    const outcome = typeof note.outcome === "string" && note.outcome in OUTCOME_FALLBACKS ? note.outcome : "unknown";
    const raw = typeof note.text === "string" ? note.text.trim() : "";
    const chars = Array.from(raw);
    const text = chars.length > MAX_TEXT_CHARS ? `${chars.slice(0, MAX_TEXT_CHARS).join("")}…` : raw;
    lines.push({ stage: note.stage, label, outcome, text: text || OUTCOME_FALLBACKS[outcome] || t("no detail") });
    if (lines.length >= MAX_NOTES) break;
  }
  return lines;
}

/** 注記の行をまとめた node。注記が無ければ null (カードの見た目は変えない)。 */
export function buildReviewNotes(review) {
  const lines = reviewLines(review);
  if (lines.length === 0) return null;
  return el("div", { class: "chat-approval-reviews" }, lines.map((line) => el("p", {
    class: `hint chat-approval-review is-${line.outcome}`,
    title: line.stage === "judge"
      ? t("An opinion from the approval judge model. It did not decide this.")
      : t("The parent agent's answer. It did not decide this."),
  }, `${line.label}: ${line.text}`)));
}
