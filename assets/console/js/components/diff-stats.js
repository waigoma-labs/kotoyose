// Added / removed line counts of one file diff (`{ old_text, new_text, unified }`), with no DOM dependency.

import { classifyUnifiedLines, computeLineDiff } from "./diff-view.js";

const tally = (lines) => lines.reduce((sum, line) => {
  if (line.type === "add") sum.additions += 1;
  else if (line.type === "remove") sum.deletions += 1;
  return sum;
}, { additions: 0, deletions: 0 });

// A live turn rebuilds its summary on every event but keeps the diff objects, so counting (a line diff) runs once per diff.
const counted = new WeakMap();

/** `{ additions, deletions }` for a diff: a unified patch is counted as written, old/new text is diffed by line. */
export function diffStats(diff) {
  if (!diff || typeof diff !== "object") return { additions: 0, deletions: 0 };
  const cached = counted.get(diff);
  if (cached) return cached;
  const result = countDiff(diff);
  counted.set(diff, result);
  return result;
}

function countDiff(diff) {
  if (typeof diff.unified === "string" && diff.unified.length > 0) return tally(classifyUnifiedLines(diff.unified));
  const hasOld = diff.old_text !== undefined && diff.old_text !== null;
  const hasNew = diff.new_text !== undefined && diff.new_text !== null;
  if (!hasOld && !hasNew) return { additions: 0, deletions: 0 };
  const computed = computeLineDiff(diff.old_text, diff.new_text);
  // Past the line limit the diff is not computed: count whole sides rather than guess at the overlap.
  if (computed.mode === "fallback") return { additions: computed.newLineCount, deletions: computed.oldLineCount };
  return tally(computed.lines);
}
