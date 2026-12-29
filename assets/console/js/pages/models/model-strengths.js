// Model strengths: DOM-free decisions on which categories to show, when scores are stale and what a save sends.

import { t } from "../../core/i18n.js";

export const STANDARD_CATEGORIES = Object.freeze(["implementation", "review", "research", "ui"]);
export const STALE_DAYS = 90;
const DAY_MS = 86_400_000;

/** The categories to show: the standard four, then any extra category the scores hold, by name. */
export function categories(strengths) {
  const extra = Object.keys(strengths?.scores ?? {}).filter((name) => !STANDARD_CATEGORIES.includes(name)).sort();
  return [...STANDARD_CATEGORIES, ...extra];
}

/** True when `measured_at` is more than STALE_DAYS before `now`; false without a date or with an unparsable one. */
export function isStale(strengths, now = new Date()) {
  const measured = Date.parse(strengths?.measured_at ?? "");
  return Number.isFinite(measured) && now.getTime() - measured > STALE_DAYS * DAY_MS;
}

/**
 * The `strengths` a save sends, or null when no score is set (the server then drops it). Changed scores become a
 * manual measurement stamped `now` without samples; unchanged scores keep the original measurement info.
 */
export function strengthsBody(scores, original, now = new Date()) {
  const entries = Object.entries(scores ?? {});
  if (entries.length === 0) return null;
  const before = original?.scores ?? {};
  const unchanged = entries.length === Object.keys(before).length && entries.every(([name, score]) => before[name] === score);
  if (unchanged && original) return { ...original, scores: { ...scores } };
  return { scores: { ...scores }, measured_by: "manual", measured_at: now.toISOString() };
}

/**
 * The read-only measurement line of the editor. The date is the first ten characters of `measured_at` as stored,
 * so an odd timestamp never throws and an offset is not shifted to UTC.
 */
export function measurementText(strengths, now = new Date()) {
  const hasScores = Object.keys(strengths?.scores ?? {}).length > 0;
  if (!strengths?.measured_at && !strengths?.measured_by) return hasScores ? t("No measurement recorded.") : t("Not measured.");
  if (!strengths.measured_at) {
    return [t`Source: ${strengths.measured_by}`, strengths.samples != null ? t`· ${strengths.samples} tasks` : null].filter(Boolean).join(" ");
  }
  const parts = [t("Measured"), String(strengths.measured_at).slice(0, 10),
    strengths.measured_by ? `· ${strengths.measured_by}` : null,
    strengths.samples != null ? t`· ${strengths.samples} tasks` : null,
    isStale(strengths, now) ? t("· Stale") : null];
  return parts.filter(Boolean).join(" ");
}
