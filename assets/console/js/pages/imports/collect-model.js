// Collect model: pure helpers for the host collection loop (range -> since, page totals, status and summary text).

import { counted, t } from "../../core/i18n.js";

export const COLLECT_SOURCES = [
  { value: "all", label: t("All sources") },
  { value: "claude", label: "Claude Code" },
  { value: "codex", label: "Codex" },
  { value: "cursor", label: "Cursor" },
  { value: "cursor-editor", label: t("Cursor (editor)") },
  { value: "grok", label: "Grok" },
];

/** A run that needs more pages than this stops and asks the user to run Collect again. */
export const MAX_PAGES = 200;

const DAY_MS = 24 * 60 * 60 * 1000;

export const COLLECT_RANGES = [
  { value: "all", label: t("All time"), days: null },
  { value: "7", label: t("Last 7 days"), days: 7 },
  { value: "30", label: t("Last 30 days"), days: 30 },
  { value: "90", label: t("Last 90 days"), days: 90 },
];

/** The RFC 3339 `since` for a range value, or null for "All time" and anything unknown. */
export function sinceFor(range, now = new Date()) {
  const days = COLLECT_RANGES.find((item) => item.value === range)?.days;
  return days ? new Date(now.getTime() - days * DAY_MS).toISOString() : null;
}

/** The request body for one page; the same body is sent for every page of a run. */
export function collectBody(source, range, now = new Date()) {
  const body = { source_kind: source || "all" };
  const since = sinceFor(range, now);
  if (since) body.since = since;
  return body;
}

export function emptyTotals() {
  return { imported: 0, duplicates: 0, skippedOwn: 0, byTool: 0, filesProcessed: 0, filesLeft: null, errors: [], scanErrors: [] };
}

const sameError = (a, b) => a?.source === b?.source && a?.file === b?.file && a?.message === b?.message;

const count = (value) => Math.max(0, Number(value) || 0);

/** Totals with one more page added. The input is not modified. */
export function addPage(totals, page) {
  return {
    imported: totals.imported + count(page?.imported),
    duplicates: totals.duplicates + count(page?.duplicates),
    skippedOwn: totals.skippedOwn + count(page?.skipped_own),
    byTool: totals.byTool + count(page?.by_tool),
    filesProcessed: totals.filesProcessed + count(page?.files_processed),
    filesLeft: count(page?.files_remaining),
    // A file that cannot be read is reported again on every page; keep each one once.
    errors: totals.errors.concat((Array.isArray(page?.errors) ? page.errors : [])
      .filter((item) => !totals.errors.some((known) => sameError(known, item)))),
    // The same unreadable folder is reported on every page; keep each one once.
    scanErrors: totals.scanErrors.concat((Array.isArray(page?.scan_errors) ? page.scan_errors : [])
      .filter((item) => !totals.scanErrors.some((known) => known.source === item.source && known.file === item.file))),
  };
}

const plural = (value, one, many) => counted(value, one, many, value.toLocaleString("en-US"));

/** The live line while a run is in progress. */
export function progressText(totals) {
  const done = t`${totals.filesProcessed.toLocaleString("en-US")} ${totals.filesProcessed === 1 ? "file" : "files"} done`;
  const left = totals.filesLeft === null ? "" : t`, ${totals.filesLeft.toLocaleString("en-US")} left`;
  return t`Imported ${plural(totals.imported, "turn", "turns")} · ${done}${left}`;
}

/** The sentences shown when a run ends (or stops, or fails part-way). */
export function summaryText(totals) {
  const parts = [t`Imported ${plural(totals.imported, "turn", "turns")} from ${plural(totals.filesProcessed, "file", "files")}.`];
  if (totals.duplicates > 0) parts.push(t`${totals.duplicates.toLocaleString("en-US")} ${totals.duplicates === 1 ? "was" : "were"} already imported.`);
  if (totals.byTool > 0) parts.push(byToolText(totals.byTool));
  if (totals.skippedOwn > 0) parts.push(t`${totals.skippedOwn.toLocaleString("en-US")} belonged to Kotoyose's own runs.`);
  if (totals.errors.length > 0) parts.push(t`${plural(totals.errors.length, "file", "files")} could not be read.`);
  if (totals.scanErrors.length > 0) parts.push(t`${plural(totals.scanErrors.length, "folder", "folders")} could not be scanned.`);
  return parts.join(" ");
}

/** One line of the error list: `file — message`. */
export function errorLine(error) {
  return `${error?.file ?? t("unknown file")} — ${error?.message ?? t("could not be read")}`;
}

/** The note for imported turns whose sessions another tool started; Chat files them under Automated. */
export function byToolText(count) {
  const value = Math.max(0, Number(count) || 0);
  if (value === 0) return "";
  return t`${value.toLocaleString("en-US")} ${value === 1 ? "was" : "were"} started by tools and filed under Automated in Chat.`;
}

/** Units a child still has to read after one Collect (0 when the child does not report it). */
export function childLeft(data) {
  return count(data?.result?.files_remaining);
}

/** The live line while a child Collect runs: the running totals, and the units left when the child reports them. */
export function childProgressText({ imported, pages, left } = {}) {
  const parts = [t`Imported ${plural(count(imported), "turn", "turns")}`, plural(count(pages), "page", "pages")];
  if (count(left) > 0) parts.push(t`${count(left).toLocaleString("en-US")} left`);
  return parts.join(" · ");
}

/**
 * Whether another child Collect should follow. It stops when nothing is left, when the page read
 * nothing, or when the left-over count did not shrink (so a unit that never completes cannot loop).
 */
export function childHasMore(previousLeft, data) {
  const left = childLeft(data);
  return left > 0 && count(data?.result?.files_scanned) > 0 && (previousLeft === null || left < previousLeft);
}

/** Whether the units left shrank since the previous page (the first page always counts). */
export function leftShrank(previousLeft, left) {
  return previousLeft === null || count(left) < previousLeft;
}
