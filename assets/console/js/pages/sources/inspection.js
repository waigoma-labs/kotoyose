// 検査の結果 (危険度・理由・ファイル) の文言と描画。追加・更新のプレビューと詳細で共通に使う。
// AI の検査は料金がかかるので、利用者がボタンを押したときだけ動かす。

import { el } from "../../core/dom.js";
import { bytesLabel } from "../../core/format.js";
import { counted, t } from "../../core/i18n.js";
import { statusChip } from "../../components/badge.js";

const SETTINGS_LINK = "#/settings/helpers";
const FOUND = {
  danger: { tone: "negative", label: t("Dangerous") },
  caution: { tone: "warning", label: t("Needs a look") },
};
const PARTIAL = { tone: "", label: t("Not fully checked") };
const RULES_ONLY = { tone: "", label: t("Not checked by AI") };
const CLEAN = { tone: "positive", label: t("No problems found") };
const NOT_CHECKED = { tone: "", label: t("Not checked") };
const CHECKING = { tone: "", label: t("Checking…") };

const GAPS = {
  no_model: t("Not read by AI."),
  truncated: t("Too large: AI read only part of it."),
  no_candidate: t("No selected model can read this source. A private or local source is not sent to a connection that may train on it."),
  budget: t("Hourly limit reached."),
  busy: t("Other checks are running. Try again in a moment."),
  timeout: t("The AI model did not answer in time."),
};
/** サーバーが 1 回のリクエストで動かす呼び出しの上限。1 回分ずつ頼み、応答が 100 秒を超えないようにする。 */
const CALLS_PER_REQUEST = 4;
const UNREAD_SHOWN = 3;
const STEP_LABELS = { rest: t("Check the rest"), large: t("Check large files") };

const gapText = (code) => (Object.hasOwn(GAPS, code) ? GAPS[code] : t("The AI check failed."));

/** The state chip. "No problems found" needs an AI model that read everything; rules alone never earn it. */
export function inspectionBadge(inspection, { checking = false } = {}) {
  if (checking && inspection?.risk !== "danger") return CHECKING;
  if (!inspection) return NOT_CHECKED;
  if (FOUND[inspection.risk]) return FOUND[inspection.risk];
  if (inspection.gap === "no_model") return RULES_ONLY;
  return inspection.gap ? PARTIAL : CLEAN;
}

function findingItem(finding) {
  const place = [finding.file, finding.line ? t`line ${finding.line}` : null].filter(Boolean).join(", ");
  return el("li", {},
    el("span", { class: finding.risk === "danger" ? "source-finding-danger" : null }, finding.text),
    place ? el("span", { class: "mono small muted source-finding-place" }, place) : null);
}

const callsText = (calls) => (calls ? ` · ${counted(calls, "call")}` : "");
const filesText = (count) => counted(count, "file");

const unreadChars = (file) => file.ranges.reduce((sum, [from, to]) => sum + to - from, 0);
/** Bytes still to read. Only characters are recorded, so a partly read file is an estimate. */
const unreadBytes = (file) => (file.chars ? (file.bytes * unreadChars(file)) / file.chars : 0);

function unreadItem(file) {
  const partly = unreadChars(file) < file.chars ? t(" · partly read") : "";
  return el("li", {},
    el("span", { class: "mono" }, file.path),
    el("span", { class: "muted" }, `${bytesLabel(file.bytes)}${partly}`));
}

/** The files the model has not finished, biggest first: that is where something could still hide. */
function unreadFiles({ unread }, onlyLarge) {
  const files = [...unread].sort((a, b) => unreadBytes(b) - unreadBytes(a));
  const bytes = Math.round(files.reduce((sum, file) => sum + unreadBytes(file), 0));
  const list = el("ul", { class: "source-unread-list small" }, files.slice(0, UNREAD_SHOWN).map(unreadItem));
  const all = files.length > UNREAD_SHOWN
    ? el("button", {
      class: "btn btn-sm btn-quiet",
      type: "button",
      onclick: () => {
        list.append(...files.slice(UNREAD_SHOWN).map(unreadItem));
        all.remove();
      },
    }, t`Show all ${files.length}`)
    : null;
  return el("details", { class: "source-unread", open: true },
    el("summary", {}, t`${onlyLarge ? counted(files.length, "large file") : filesText(files.length)} not read · ${bytesLabel(bytes)}`),
    list, all);
}

/** What one more press sends: everything that is left, or the next part of it. */
function stepText(step, model) {
  return step.calls < step.total_calls
    ? t`Sends the next part to ${model} · ${step.calls} of ${step.total_calls} calls`
    : t`Sends ${filesText(step.files)} to ${model}${callsText(step.calls)}`;
}

/**
 * Runs what one press asked for, and nothing after a failure.
 * @param {(ask: object) => Promise<{inspection: object}>} request
 * @param {{scope: string, calls: number}|null} step null starts from the beginning
 */
export async function runCheck(request, step) {
  if (!step) return (await request({})).inspection;
  let latest = null;
  for (let left = step.calls; left > 0; left -= CALLS_PER_REQUEST) {
    try {
      const ask = { scope: step.scope, calls: Math.min(left, CALLS_PER_REQUEST) };
      latest = (await request(ask)).inspection;
    } catch (error) {
      if (!latest) throw error;
      return { ...latest, gap: "failed" };
    }
    if (latest.gap !== "truncated") break;
  }
  return latest;
}

/** What the check read and what it did not. The chip already says "Not checked by AI". */
function readNodes(inspection, onlyLarge) {
  if (!inspection || inspectionBadge(inspection) === RULES_ONLY) return [];
  const { gap, model, coverage } = inspection;
  if (!gap) return [el("p", { class: "hint" }, t`Read by ${model}. It can miss things: import only from people you trust.`)];
  if (!coverage) return [el("p", { class: "hint" }, gapText(gap))];
  const read = t`Read ${coverage.files - coverage.unread.length} of ${filesText(coverage.files)} with ${model}.`;
  return [
    el("p", { class: "hint" }, gap === "truncated" ? read : `${gapText(gap)} ${read}`),
    unreadFiles(coverage, onlyLarge),
  ];
}

/**
 * Findings, then what the check could not cover, then the way to ask an AI model.
 * @param {object|null} inspection
 * @param {object} [options]
 * @param {object|boolean} [options.checking] a model is reading the files now; the step when it reads the rest
 * @param {string|null} [options.model] the model that would read them; without one there is a link to choose it
 * @param {number|string|null} [options.calls] how many calls a check from the beginning takes
 * @param {boolean} [options.repeat] offer the check again after a complete one
 * @param {((step: object|null) => void)|null} [options.onCheck] starts the check
 */
export function inspectionDetails(inspection, { checking = false, model = null, calls = null, repeat = false, onCheck = null } = {}) {
  const nodes = [];
  const findings = inspection?.findings ?? [];
  if (findings.length) nodes.push(el("ul", { class: "source-finding-list small" }, findings.map(findingItem)));
  if (checking) {
    nodes.push(el("p", { class: "hint" }, checking.calls > CALLS_PER_REQUEST ? t("Reading… up to 3 minutes") : t("Reading… up to 90 seconds")));
    return nodes;
  }
  // The large files wait until the others are read.
  const step = inspection?.coverage ? inspection.next?.[0] ?? null : null;
  nodes.push(...readNodes(inspection, step?.scope === "large"));
  const first = !inspection || inspection.gap === "no_model";
  if (!onCheck || !(first || inspection.gap || repeat)) return nodes;
  const label = step ? STEP_LABELS[step.scope] : first ? t("Check with AI") : t("Check again");
  nodes.push(model
    ? el("div", { class: "source-ai-check" },
      el("button", { class: "btn btn-sm", type: "button", "data-source-action": "inspect", onclick: () => onCheck(step) }, label),
      el("span", { class: "hint" }, step ? stepText(step, model) : t`Sends the files to ${model}${callsText(calls)}`))
    : el("p", { class: "hint" }, el("a", { href: SETTINGS_LINK }, t("Choose a model")), t(" to check with AI")));
  return nodes;
}

export const inspectionChip = (inspection, options) => statusChip(inspectionBadge(inspection, options));
