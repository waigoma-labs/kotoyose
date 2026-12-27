// The paged history of the open conversation: joins the newest page and the older pages onto `chat.turns`, loads older
// turns on request (the "Load older turns" row, Rewind, Fork), and starts over when the cursor is gone.
// The DOM stays in conversation.js (`prependHistoricalTurns`, `syncOlderRow`); this module only moves turns and state.

import { t } from "../../core/i18n.js";
import { isTouchInput } from "../../core/touch.js";
import { api } from "../../core/api.js";
import {
  HISTORY_PAGE_MAX, delegatedParent, emptyPaging, historyPageSize, mergeLatestPage, prependOlderPage, withLegacyHandoff,
} from "./history-paging.js";
import { OLDER_STATUS } from "./older-row.js";

/** How one read of an older page ended. */
export const OLDER_RESULT = Object.freeze({ LOADED: "loaded", FAILED: "failed", RESTARTED: "restarted", STALE: "stale" });

/**
 * `chat` supplies the turns and the screen (`turns`, `sessionEvents`, `prependHistoricalTurns`, `syncOlderRow`, …);
 * `onCursorLost` reads the conversation again from its newest page (the server no longer knows the cursor: 400).
 */
export function createHistoryLoader(chat, { fetchDetail = (key, options) => api.sessionDetail(key, options), onCursorLost = async () => false } = {}) {
  let paging = emptyPaging();
  let status = OLDER_STATUS.IDLE;
  let error = null;
  let hasRealHandoff = false;
  let generation = 0;
  let inflight = null;

  const setStatus = (next, message = null) => {
    status = next;
    error = message;
    chat.syncOlderRow?.();
  };

  function reset() {
    generation += 1;
    paging = emptyPaging();
    status = OLDER_STATUS.IDLE;
    error = null;
    hasRealHandoff = false;
    inflight = null;
  }

  /**
   * Join the newest page of a detail onto the loaded turns. `fresh` drops what was loaded (a conversation just opened,
   * or one that is read again from the start). Returns the turns, with a legacy handoff taken out of the first one.
   */
  function applyLatest(detail, { fresh = false } = {}) {
    if (fresh) reset();
    const before = paging.olderCursor;
    const merged = mergeLatestPage(fresh ? [] : chat.turns, paging, detail);
    paging = merged.paging;
    if (paging.olderCursor !== before) {
      generation += 1;
      status = OLDER_STATUS.IDLE;
      error = null;
    }
    hasRealHandoff = Boolean(detail?.handoff);
    const legacy = withLegacyHandoff(merged.turns, paging, hasRealHandoff);
    return {
      turns: legacy.turns,
      legacyHandoff: legacy.handoff,
      delegatedFrom: delegatedParent(legacy.turns, paging),
    };
  }

  /**
   * Reads the page before the loaded turns and puts it in front. `withEvents`: the events of the page's turns are read
   * first, so its bubbles come in complete (steps, Thinking rows, Activity label) and nothing above the reader grows later.
   */
  function loadOlder({ limit = historyPageSize(), withEvents = !isTouchInput() } = {}) {
    if (inflight) return inflight;
    if (!paging.hasOlder) return Promise.resolve(OLDER_RESULT.LOADED);
    const key = chat.conversationKey;
    const cursor = paging.olderCursor;
    const mine = generation;
    const stale = () => !chat.isAlive() || chat.conversationKey !== key || mine !== generation;
    setStatus(OLDER_STATUS.LOADING);
    const run = (async () => {
      try {
        const detail = await fetchDetail(key, {
          provider: chat.sourceProvider, runtimeSessionId: chat.sourceRuntimeSessionId, limit, before: cursor,
        });
        if (stale()) return OLDER_RESULT.STALE;
        if (withEvents) {
          const incoming = prependOlderPage(chat.turns, paging, detail).added;
          await chat.sessionEvents.ensureAllEvents(incoming.map((turn) => turn.id).filter((id) => id != null));
          if (stale()) return OLDER_RESULT.STALE;
        }
        const merged = prependOlderPage(chat.turns, paging, detail);
        paging = merged.paging;
        // Reaching the conversation's start: its first turn may carry the old handoff text.
        const turns = paging.hasOlder ? merged.turns : withLegacyHandoff(merged.turns, paging, hasRealHandoff).turns;
        chat.turns = turns;
        chat.sessionEvents.setTurns(turns);
        chat.prependHistoricalTurns(turns.slice(0, merged.added.length));
        setStatus(OLDER_STATUS.IDLE);
        chat.refreshInsights?.();
        return OLDER_RESULT.LOADED;
      } catch (err) {
        if (stale()) return OLDER_RESULT.STALE;
        if (err?.status === 400) {
          // The cursor is not a turn of this conversation any more: read it again from its newest turns.
          setStatus(OLDER_STATUS.IDLE);
          await onCursorLost();
          return OLDER_RESULT.RESTARTED;
        }
        setStatus(OLDER_STATUS.FAILED, err?.message || t("Request failed"));
        return OLDER_RESULT.FAILED;
      } finally {
        if (inflight === run) inflight = null;
      }
    })();
    inflight = run;
    return run;
  }

  /**
   * Reads every older turn (Rewind and Fork need them all), without their events. `{ ok: true }` when none is left;
   * otherwise `{ ok: false, reason }` says why it stopped.
   */
  async function loadAllOlder() {
    let restarts = 0;
    while (paging.hasOlder) {
      const result = await loadOlder({ limit: HISTORY_PAGE_MAX, withEvents: false });
      if (result === OLDER_RESULT.FAILED) return { ok: false, reason: error ?? t("the request failed") };
      if (result === OLDER_RESULT.STALE) return { ok: false, reason: t("the conversation changed while its older turns were loading") };
      if (result === OLDER_RESULT.RESTARTED && (restarts += 1) > 1) {
        return { ok: false, reason: t("the history was read again from the start twice while loading") };
      }
    }
    return { ok: true, reason: null };
  }

  return {
    applyLatest,
    loadOlder,
    loadAllOlder,
    reset,
    /** For the row at the top: whether older turns exist and how the read of them stands. */
    info: () => ({ hasOlder: paging.hasOlder, status, error }),
    hasOlder: () => paging.hasOlder,
    /** Turns before the oldest loaded one (added to the Trajectory's turn numbers). */
    olderCount: () => paging.olderCount,
    isLoading: () => inflight !== null,
  };
}
