// DOM-free model of the paged conversation history: which turns are loaded, where the older ones continue, and how a
// page from `GET /admin/sessions/{key}?limit=N&before=<id>` joins the turns already on screen.

import { t } from "../../core/i18n.js";
import { isTouchInput } from "../../core/touch.js";
import { legacyHandoff } from "./handoff-divider-model.js";

/** Turns read when a conversation opens, and with each "Load older turns". */
export const HISTORY_PAGE_SIZE = 40;
const TOUCH_PAGE_SIZE = 15;
/** Turns read at a time: fewer on a phone, whose line may be slow (index.html asks for the first page with the same numbers). */
export const historyPageSize = () => (isTouchInput() ? TOUCH_PAGE_SIZE : HISTORY_PAGE_SIZE);
/** The server's largest page: reading everything older (Rewind, Fork) asks for this many at a time. */
export const HISTORY_PAGE_MAX = 200;

/** Said by the Trajectory and the Changes panel while older turns exist that were not loaded: they show the loaded ones. */
export const OLDER_NOT_LOADED = t("Older turns are not loaded.");

/**
 * What is known about the turns not loaded yet.
 * `olderCount` is how many turns lie before the oldest loaded one (the Trajectory's turn numbers start after them);
 * `firstTurn` is the conversation's first turn as stored, kept while it is not loaded.
 */
export function emptyPaging() {
  return { hasOlder: false, olderCursor: null, olderCount: 0, firstTurn: null };
}

const turnsOf = (page) => (Array.isArray(page?.turns) ? page.turns : []);
const hasOlderPage = (page) => page?.has_older === true && page.older_cursor != null;

function pagingOfLatest(page) {
  const turns = turnsOf(page);
  const hasOlder = hasOlderPage(page);
  const total = Number.isFinite(page?.turn_total) ? page.turn_total : turns.length;
  return {
    hasOlder,
    olderCursor: hasOlder ? page.older_cursor : null,
    olderCount: hasOlder ? Math.max(0, total - turns.length) : 0,
    firstTurn: hasOlder ? page.first_turn ?? null : null,
  };
}

/**
 * Join the newest page onto the turns loaded so far. The page replaces the loaded turns it overlaps (they may have
 * finished since); the older ones before it are kept, with the cursor to the still older ones. A page that does not
 * reach the loaded turns leaves a gap that cannot be told from here, so it replaces everything.
 */
export function mergeLatestPage(loaded, paging, page) {
  const fresh = turnsOf(page);
  const freshIds = new Set(fresh.map((turn) => turn.id).filter((id) => id != null));
  const at = loaded.findIndex((turn) => turn.id != null && freshIds.has(turn.id));
  if (at <= 0) return { turns: fresh.slice(), paging: pagingOfLatest(page) };
  return { turns: [...loaded.slice(0, at), ...fresh], paging };
}

/** Put the page that lies before the loaded turns in front of them (a turn already loaded is not added twice). */
export function prependOlderPage(loaded, paging, page) {
  const have = new Set(loaded.map((turn) => turn.id).filter((id) => id != null));
  const added = turnsOf(page).filter((turn) => turn.id == null || !have.has(turn.id));
  const hasOlder = hasOlderPage(page);
  return {
    turns: [...added, ...loaded],
    added,
    paging: {
      hasOlder,
      olderCursor: hasOlder ? page.older_cursor : null,
      olderCount: hasOlder ? Math.max(0, paging.olderCount - added.length) : 0,
      firstTurn: hasOlder ? paging.firstTurn ?? page.first_turn ?? null : null,
    },
  };
}

/**
 * The old "Previous conversation:" handoff lives inside the first turn's prompt. While that turn is not loaded it is
 * read from `paging.firstTurn`; once loaded, its prompt is cut down to what the user wrote (kept on the turn as
 * `_legacyHandoff`, so a later merge does not lose it). A real handoff record wins over all of this.
 * Returns the turns (the first one possibly replaced) and the handoff record, or null.
 */
export function withLegacyHandoff(turns, paging, hasRealHandoff) {
  if (hasRealHandoff) return { turns, handoff: null };
  if (paging.hasOlder) {
    const first = paging.firstTurn;
    return { turns, handoff: first ? legacyHandoff(first.prompt, first.model)?.record ?? null : null };
  }
  const first = turns[0];
  if (!first) return { turns, handoff: null };
  if (first._legacyHandoff) return { turns, handoff: first._legacyHandoff };
  const legacy = legacyHandoff(first.prompt, first.model);
  if (!legacy) return { turns, handoff: null };
  return {
    turns: [{ ...first, prompt: legacy.prompt, _legacyHandoff: legacy.record }, ...turns.slice(1)],
    handoff: legacy.record,
  };
}

/** The conversation this one was delegated from: the first turn that says so, the unloaded first turn included. */
export function delegatedParent(turns, paging) {
  return [paging.hasOlder ? paging.firstTurn : null, ...turns]
    .map((turn) => turn?.metadata?.parent_conversation_key)
    .find((parent) => typeof parent === "string" && parent);
}
