// Pure model of the Changes panel: the file diffs the tools produced in a conversation, grouped by path.
// It reads the same per-turn events the Trajectory tab does (`summary.events`), so no new API is involved.

import { diffStats } from "../../components/diff-stats.js";
import { mergeToolEntry, normalizeToolEvent, trajectoryRowCategory } from "./tool-event.js";

/** Merged tool entries of one turn that carry `output.diffs`, in the order their calls first appeared. */
function diffEntries(events) {
  const entries = new Map();
  let anonymous = 0;
  for (const raw of events || []) {
    const ev = normalizeToolEvent(raw);
    if (trajectoryRowCategory(ev.eventKind) !== "tool") continue;
    const key = ev.id || `anonymous-${anonymous++}`;
    entries.set(key, mergeToolEntry(entries.get(key) || {}, { ...ev, id: ev.id }));
  }
  return [...entries.values()].filter((entry) => Array.isArray(entry.output?.diffs) && entry.output.diffs.length > 0);
}

// Turn summaries are memoized upstream and keep their identity while unchanged, so their diffs are counted once.
const perSummary = new WeakMap();

function summaryDiffs(summary) {
  if (!summary || typeof summary !== "object") return [];
  const cached = perSummary.get(summary);
  if (cached) return cached;
  const list = diffEntries(summary.events).map((entry) => entry.output.diffs
    .filter((diff) => typeof diff?.path === "string" && diff.path.trim())
    .map((diff) => ({ diff, stats: diffStats(diff) })));
  perSummary.set(summary, list);
  return list;
}

/**
 * `{ files, additions, deletions }` for the whole conversation. `files` holds one row per path, most recently
 * changed first; each row has its `diffs` in the order they happened and the summed `additions` / `deletions`.
 */
export function collectChanges(turnSummaries) {
  const byPath = new Map();
  let position = 0;
  for (const summary of turnSummaries || []) {
    for (const entryDiffs of summaryDiffs(summary)) {
      position += 1;
      for (const { diff, stats } of entryDiffs) {
        const file = byPath.get(diff.path) ?? { path: diff.path, diffs: [], additions: 0, deletions: 0, position: 0 };
        file.diffs.push(diff);
        file.additions += stats.additions;
        file.deletions += stats.deletions;
        file.position = position;
        byPath.set(diff.path, file);
      }
    }
  }
  const files = [...byPath.values()].sort((a, b) => b.position - a.position)
    .map(({ position: _position, ...file }) => file);
  return {
    files,
    additions: files.reduce((sum, file) => sum + file.additions, 0),
    deletions: files.reduce((sum, file) => sum + file.deletions, 0),
  };
}

// Each diff object gets a number the first time it is seen, so "same diffs" can be told from "same counts".
const diffIds = new WeakMap();
let nextDiffId = 1;
const diffId = (diff) => {
  if (!diffIds.has(diff)) diffIds.set(diff, nextDiffId++);
  return diffIds.get(diff);
};

/** A stable text for "did the visible changes change?" (paths, order, counts and the very diffs), so the panel redraws only then. */
export function changesSignature(changes) {
  return JSON.stringify(changes.files.map((file) => [file.path, file.additions, file.deletions, file.diffs.map(diffId)]));
}
