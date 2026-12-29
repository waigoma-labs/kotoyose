import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { effortLabel, modelLabel } from "../../components/model-label.js";
import { statusChip } from "../../components/badge.js";
import { categories, isStale } from "./model-strengths.js";
import { isUnsupported, unsupportedTitle } from "./model-support.js";

/** The chip with a hover title only; `detail` would also print the text inside the compact tag row. */
function withTitle(chip, title) {
  chip.title = title;
  return chip;
}

const CATEGORY_SHORT = { implementation: "impl" };

/** Small "name score" tags for the categories that have a score, plus Stale when the measurement is old. */
function strengthTags(strengths) {
  const scores = strengths?.scores ?? {};
  const names = categories(strengths).filter((name) => scores[name] != null);
  if (!names.length) return null;
  return el("span", { class: "strength-tags", title: t("Strengths (1–5)") },
    names.map((name) => el("span", { class: "chip chip-strength mono", title: t`${name}: ${scores[name]} of 5` },
      `${CATEGORY_SHORT[name] ?? name} ${scores[name]}`)),
    isStale(strengths) ? withTitle(statusChip({ tone: "warning", label: t("Stale") }), t("Measured more than 90 days ago")) : null);
}

const EFFORT_SHORT = { minimal: "min", medium: "med", xhigh: "xhigh" };
/** Cost tiers run 1 (cheapest) to 5; a server or config from before them may still say low / medium / high. */
export const COST_TIERS = 5;
const LEGACY_COSTS = { low: 1, medium: 3, high: 5 };

/** The tier 1–5 of a cost value, or null when unknown. */
export function costTier(cost) {
  const tier = typeof cost === "string" ? LEGACY_COSTS[cost] ?? Number(cost) : cost;
  return Number.isInteger(tier) && tier >= 1 && tier <= COST_TIERS ? tier : null;
}

function effortRange(efforts) {
  const shorts = efforts.map((step) => EFFORT_SHORT[step] ?? step);
  return shorts.length > 2 ? `${shorts[0]}–${shorts.at(-1)}` : shorts.join(" · ");
}

/** Compact split-list row options for a catalog or config model. */
export function modelRow(model) {
  const efforts = model.efforts ?? [];
  const tier = costTier(model.cost);
  const cost = tier ? t`Cost: ${tier} of ${COST_TIERS}` : null;
  const effortTitle = t`Efforts: ${efforts.map((step) => `${effortLabel(step)}${step === model.effort ? t(" (default)") : ""}`).join(", ")}`;
  return {
    title: modelLabel(model),
    aside: isUnsupported(model)
      ? withTitle(statusChip({ tone: "warning", label: t("Not supported") }), unsupportedTitle(model)) : null,
    tooltip: [model.model ?? model.model_ref, efforts.length ? effortRange(efforts) : null, cost].filter(Boolean).join(" · "),
    secondary: el("span", { class: "model-secondary" },
      el("span", { class: "mono model-id" }, model.model ?? model.model_ref),
      efforts.length || tier ? el("span", { class: "model-meta mono" },
        efforts.length ? el("span", { class: "effort-range", title: effortTitle }, effortRange(efforts)) : null,
        tier ? el("span", { class: "cost-tier", title: cost },
          el("span", { "aria-hidden": "true" }, "$".repeat(tier), el("span", { class: "cost-off" }, "$".repeat(COST_TIERS - tier))),
          el("span", { class: "sr-only" }, cost)) : null) : null,
      strengthTags(model.strengths)),
  };
}
