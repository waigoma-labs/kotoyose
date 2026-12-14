// Model strengths: DOM-free decisions on which categories to show, when scores are stale and what a save sends.

export const STANDARD_CATEGORIES = Object.freeze(["implementation", "review", "research", "ui"]);
export const STALE_DAYS = 90;
const DAY_MS = 86_400_000;

/** The categories to show: the standard four, then any extra category the scores hold, by name. */
export function categories(strengths) {
  const extra = Object.keys(strengths?.scores ?? {}).filter((name) => !STANDARD_CATEGORIES.includes(name)).sort();
  return [...STANDARD_CATEGORIES, ...extra];
}

/** True when `measured_at` is more than STALE_DAYS before `now`; false without a date. */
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
