// 検査の結果 (危険度・理由・ファイル) の文言と描画。追加・更新のプレビューと詳細で共通に使う。
// AI の検査は料金がかかるので、利用者がボタンを押したときだけ動かす。

import { el } from "../../core/dom.js";
import { statusChip } from "../../components/badge.js";

const SETTINGS_LINK = "#/settings/helpers";
const FOUND = {
  danger: { tone: "negative", label: "Dangerous" },
  caution: { tone: "warning", label: "Needs a look" },
};
const PARTIAL = { tone: "", label: "Not fully checked" };
const RULES_ONLY = { tone: "", label: "Not checked by AI" };
const CLEAN = { tone: "positive", label: "No problems found" };
const NOT_CHECKED = { tone: "", label: "Not checked" };
const CHECKING = { tone: "", label: "Checking…" };

const GAPS = {
  no_model: "Only the basic checks have run. No AI model has read the files.",
  truncated: "The source is too large, so the AI model read only part of it.",
  no_candidate: "No selected model can read this source. A private or local source is not sent to a connection that may train on it.",
  budget: "The hourly limit for these checks was reached.",
  busy: "Other checks are running. Try again in a moment.",
  timeout: "The AI model did not answer in time.",
};
const gapText = (code) => (Object.hasOwn(GAPS, code) ? GAPS[code] : "The AI check failed.");

/** The state chip. "No problems found" needs an AI model that read everything; rules alone never earn it. */
export function inspectionBadge(inspection, { checking = false } = {}) {
  if (checking && inspection?.risk !== "danger") return CHECKING;
  if (!inspection) return NOT_CHECKED;
  if (FOUND[inspection.risk]) return FOUND[inspection.risk];
  if (inspection.gap === "no_model") return RULES_ONLY;
  return inspection.gap ? PARTIAL : CLEAN;
}

function findingItem(finding) {
  const place = [finding.file, finding.line ? `line ${finding.line}` : null].filter(Boolean).join(", ");
  return el("li", {},
    el("span", { class: finding.risk === "danger" ? "source-finding-danger" : null }, finding.text),
    place ? el("span", { class: "mono small muted source-finding-place" }, place) : null);
}

const callsText = (calls) => (calls ? ` in ${calls} ${calls === 1 ? "call" : "calls"}` : "");

/**
 * Findings, then what the check could not cover, then the way to ask an AI model.
 * @param {object|null} inspection
 * @param {object} [options]
 * @param {boolean} [options.checking] a model is reading the files now
 * @param {string|null} [options.model] the model that would read them; without one there is a link to choose it
 * @param {number|null} [options.calls] how many calls that takes, when it is known
 * @param {boolean} [options.repeat] offer the check again after a complete one
 * @param {(() => void)|null} [options.onCheck] starts the check
 */
export function inspectionDetails(inspection, { checking = false, model = null, calls = null, repeat = false, onCheck = null } = {}) {
  const nodes = [];
  const findings = inspection?.findings ?? [];
  if (findings.length) nodes.push(el("ul", { class: "source-finding-list small" }, findings.map(findingItem)));
  if (checking) {
    nodes.push(el("p", { class: "hint" }, "An AI model is reading the files. This can take up to a minute and a half."));
    return nodes;
  }
  if (inspection) {
    nodes.push(el("p", { class: "hint" }, inspection.gap ? gapText(inspection.gap)
      : `Read by ${inspection.model}. The check can miss things, so import only from people you trust.`));
  }
  const first = !inspection || inspection.gap === "no_model";
  // The same model would stop at the same place again.
  const useful = first || (inspection.gap ? inspection.gap !== "truncated" : repeat);
  if (!onCheck || !useful) return nodes;
  nodes.push(model
    ? el("div", { class: "source-ai-check" },
      el("button", { class: "btn btn-sm", type: "button", "data-source-action": "inspect", onclick: onCheck }, first ? "Check with AI" : "Check again"),
      el("span", { class: "hint" }, `Sends the files to ${model}${callsText(calls)}. Nothing is sent until you press it.`))
    : el("p", { class: "hint" }, el("a", { href: SETTINGS_LINK }, "Choose a model"), " to have AI read the files when you ask."));
  return nodes;
}

export const inspectionChip = (inspection, options) => statusChip(inspectionBadge(inspection, options));
