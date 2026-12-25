// What the last few open conversations showed, so opening one again draws it at once while the Host is asked for the
// current state. In this tab's memory only; the Host's answer always wins (see reloadConversation in index.js).

import { isInProgressInteraction } from "./turn-status.js";

const LIMIT = 6;
const kept = new Map();

/**
 * The newest page as the screen has it: the page last read, with the turns that finished on this screen since.
 * Older pages the reader loaded are left out, so the page's own cursor still fits. Null when the two do not line up.
 */
export function shownPage(detail, turns) {
  const read = Array.isArray(detail?.turns) ? detail.turns : [];
  const from = read.length ? turns.findIndex((turn) => turn.id === read[0].id) : 0;
  if (from < 0) return null;
  const shown = turns.slice(from).filter((turn) => !isInProgressInteraction(turn));
  if (!shown.length) return null;
  const total = Number.isFinite(detail?.turn_total) ? detail.turn_total : read.length;
  return { ...detail, turns: shown, turn_total: Math.max(0, total - read.length) + shown.length };
}

/** `entry` is `{ detail, events, catalog }`; `detail` null (nothing worth showing) forgets the conversation. */
export function keepConversation(key, entry) {
  kept.delete(key);
  if (!entry?.detail) return;
  kept.set(key, entry);
  if (kept.size > LIMIT) kept.delete(kept.keys().next().value);
}

export const keptConversation = (key) => kept.get(key) ?? null;

export const forgetConversation = (key) => { kept.delete(key); };

/** Whether both lists draw the same turns. A turn that finished on this screen has no stored row yet: never the same. */
export function sameTurns(a, b) {
  return a.length === b.length && a.every((turn, i) => turn === b[i]
    || (!turn._turnRecord && !b[i]._turnRecord && JSON.stringify(turn) === JSON.stringify(b[i])));
}

export function _resetForTest() {
  kept.clear();
}
