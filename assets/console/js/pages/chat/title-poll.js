// Picks up the automatic title the Host writes after a conversation's first turn.
// There is no push channel for it, so the open conversation's detail is re-read a few times (`auto_title_state`).

import { api } from "../../core/api.js";

/**
 * Milliseconds after the start at which the detail is read again (at most five reads).
 * One title call is cut off after 60 s, so the last read lands just after that.
 */
export const TITLE_POLL_DELAYS_MS = Object.freeze([3000, 8000, 15000, 30000, 60000]);

const COMPLETED = new Set(["completed", "done_unread"]);

function originOf(turn) {
  return turn?.turn_origin ?? turn?.metadata?.turn_origin ?? null;
}

// The same rule as the Host's "first eligible turn": finished, a non-blank reply, and not a wake / delegated turn.
function isTitleTurn(turn) {
  if (!turn || typeof turn !== "object") return false;
  if (!COMPLETED.has(String(turn.status ?? "").toLowerCase())) return false;
  if (originOf(turn)) return false;
  return typeof turn.response === "string" && turn.response.trim() !== "";
}

function isSameTurn(a, b) {
  return a === b
    || (a?.id != null && a.id === b?.id)
    || (a?._turnRecord != null && a._turnRecord === b?._turnRecord);
}

/** The history-turn shape of a live record, enough for `isFirstTitleTurn` (it matches the turn pushed to `chat.turns`). */
export function titleTurnOfRecord(record) {
  return {
    id: record.interactionId ?? null,
    _turnRecord: record,
    status: record.status,
    response: record.text || "",
    metadata: record.turnOrigin ? { turn_origin: record.turnOrigin } : {},
  };
}

/**
 * True when `completedTurn` is the first eligible turn of the conversation and no manual title exists.
 * `turns` may or may not already contain `completedTurn`; it is never counted against itself.
 * `olderNotLoaded`: turns before `turns` exist but are not loaded, so this cannot be told to be the first one
 * (a title that is still due shows as `auto_title_state: "pending"` when the conversation is read).
 */
export function isFirstTitleTurn(turns, completedTurn, customTitle, { olderNotLoaded = false } = {}) {
  if (customTitle || olderNotLoaded || !isTitleTurn(completedTurn)) return false;
  return !(turns ?? []).some((turn) => !isSameTurn(turn, completedTurn) && isTitleTurn(turn));
}

/**
 * One poller per chat page. `start()` binds to the conversation open right now; a timer or a reply that finds
 * another conversation (or a closed page) drops out silently.
 */
export function createTitlePoll(chat, { fetchDetail = api.sessionDetail.bind(api), setTimer = setTimeout, clearTimer = clearTimeout } = {}) {
  let active = null;

  const stopRun = (run) => {
    if (!run) return;
    run.stopped = true;
    if (run.timer != null) clearTimer(run.timer);
    run.timer = null;
    if (active === run) active = null;
  };

  const bound = (run) => !run.stopped && chat.isAlive() && chat.conversationKey === run.key;

  // `customAtRequest` is the manual title when the request went out: a rename made while it was in flight wins.
  function applyDone(detail, customAtRequest) {
    chat.sessionAutoTitle = detail.auto_title || null;
    if (chat.sessionCustomTitle === customAtRequest) {
      chat.sessionCustomTitle = detail.custom_title || null;
      if (detail.title) chat.sessionTitle = detail.title;
    }
    // Only the title text: updateHeader() would also close the header menu the user may have open.
    chat.syncTitle();
    void chat.loadSessions();
  }

  function schedule(run) {
    if (run.attempt >= TITLE_POLL_DELAYS_MS.length) {
      stopRun(run);
      return;
    }
    const previous = run.attempt === 0 ? 0 : TITLE_POLL_DELAYS_MS[run.attempt - 1];
    const wait = TITLE_POLL_DELAYS_MS[run.attempt] - previous;
    run.timer = setTimer(() => tick(run), wait);
  }

  async function tick(run) {
    run.timer = null;
    if (!bound(run)) { stopRun(run); return; }
    run.attempt += 1;
    const customAtRequest = chat.sessionCustomTitle;
    let detail = null;
    try {
      // Only the title is read: one turn is enough.
      detail = await fetchDetail(run.key, {
        provider: chat.sourceProvider, runtimeSessionId: chat.sourceRuntimeSessionId, limit: 1,
      });
    } catch {
      detail = null;
    }
    if (!bound(run)) { stopRun(run); return; }
    const state = detail?.auto_title_state;
    if (state === "done") {
      stopRun(run);
      applyDone(detail, customAtRequest);
    } else if (detail && state !== "pending") {
      stopRun(run);
    } else {
      schedule(run);
    }
  }

  return {
    /** Begin polling the open conversation; a second call for the same conversation keeps the running poll. */
    start() {
      const key = chat.conversationKey;
      if (!key || !chat.isAlive()) return;
      if (active && !active.stopped && active.key === key) return;
      stopRun(active);
      active = { key, attempt: 0, timer: null, stopped: false };
      schedule(active);
    },
    stop() { stopRun(active); },
    isRunning() { return Boolean(active && !active.stopped); },
  };
}
