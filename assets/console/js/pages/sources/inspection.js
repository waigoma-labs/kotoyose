// 取り込む前の検査の結果 (危険度・理由・ファイル) の文言と描画。追加・更新のプレビューと詳細で共通に使う。

import { el } from "../../core/dom.js";
import { statusChip } from "../../components/badge.js";

const SETTINGS_LINK = "#/settings/automation";
const FOUND = {
  danger: { tone: "negative", label: "Dangerous" },
  caution: { tone: "warning", label: "Needs a look" },
};
const PARTIAL = { tone: "", label: "Not fully checked" };
const CLEAN = { tone: "positive", label: "No problems found" };
const NOT_CHECKED = { tone: "", label: "Not checked" };
const CHECKING = { tone: "", label: "Checking…" };

const GAPS = {
  no_model: "Only the built-in rules were used. No AI model has read the files.",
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
  return FOUND[inspection.risk] ?? (inspection.gap ? PARTIAL : CLEAN);
}

function findingItem(finding) {
  const place = [finding.file, finding.line ? `line ${finding.line}` : null].filter(Boolean).join(", ");
  return el("li", {},
    el("span", { class: finding.risk === "danger" ? "source-finding-danger" : null }, finding.text),
    place ? el("span", { class: "mono small muted source-finding-place" }, place) : null);
}

/** Findings, then what the check could not cover. `onRetry` adds a button when the AI check can be repeated. */
export function inspectionDetails(inspection, { checking = false, onRetry = null } = {}) {
  const nodes = [];
  const findings = inspection?.findings ?? [];
  if (findings.length) nodes.push(el("ul", { class: "source-finding-list small" }, findings.map(findingItem)));
  if (checking) {
    nodes.push(el("p", { class: "hint" }, "An AI model is reading the files. This can take up to a minute and a half."));
  } else if (inspection?.gap) {
    nodes.push(el("p", { class: "hint" }, gapText(inspection.gap), " ",
      inspection.gap === "no_model" ? el("a", { href: SETTINGS_LINK }, "Choose a model") : null));
    if (onRetry && inspection.gap !== "no_model" && inspection.gap !== "truncated") {
      nodes.push(el("div", {}, el("button", { class: "btn btn-sm", type: "button", onclick: onRetry }, "Check again")));
    }
  } else if (inspection) {
    nodes.push(el("p", { class: "hint" }, `Read by ${inspection.model}. The check can miss things, so import only from people you trust.`));
  }
  return nodes;
}

export const inspectionChip = (inspection, options) => statusChip(inspectionBadge(inspection, options));
