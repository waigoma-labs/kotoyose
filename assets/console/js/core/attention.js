// Reads the Host's count of what needs the owner (`GET /admin/chat/attention`: approvals, questions, unread replies)
// for the marks in the conversation list and, inside the desktop app, for the app's badge. The page does the reading, so
// the sign-in cookie stays inside the WebView and the app holds no secret. The counts are the Host's own and are passed
// on unchanged; the page never adds them up.

import { attentionMessage, normalizeCounts } from "./desktop-bridge.js";

const ZERO_COUNTS = Object.freeze({ approvals: 0, questions: 0, unread: 0, total: 0 });
const MAX_RELOAD_MEMORY = 50;

/** How often the Host is asked while the window is in view, and while it is not. */
export const FOREGROUND_POLL_MS = 15_000;
export const BACKGROUND_POLL_MS = 60_000;
/** Pause before an extra read that a confirmed read position asked for, so a burst of them makes one read. */
export const REFRESH_DELAY_MS = 300;

/** Identity of one item, stable across reads: the same approval or unread reply keeps its key. Null when unusable. */
export function itemKey(item) {
  if (!item || typeof item !== "object") return null;
  if (item.kind === "approval" || item.kind === "question") {
    return item.request_id ? `${item.kind}:${item.request_id}` : null;
  }
  if (item.kind === "unread") {
    return item.conversation_key && item.interaction_id != null
      ? `unread:${item.conversation_key}:${item.interaction_id}`
      : null;
  }
  return null;
}

/**
 * How many items are new since `known` (a Set of keys from the previous read). `skip` holds keys that must not count,
 * such as a reply to the conversation in view. With no previous read (`known` is null) nothing is new: what was
 * already waiting when the page opened is shown in the counts but does not flash.
 */
export function countNewItems(known, items, skip = new Set()) {
  if (!known) return 0;
  let fresh = 0;
  for (const item of items) {
    const key = itemKey(item);
    if (key && !known.has(key) && !skip.has(key)) fresh += 1;
  }
  return fresh;
}

/**
 * Polls the Host and reports to the page and the app.
 *
 * @param {object} deps
 * @param {() => Promise<any>} deps.fetchAttention reads `/admin/chat/attention`
 * @param {(message: object) => void} deps.post sends a message to the app
 * @param {(view: object | null) => void} [deps.onView] gets each good answer, and null once the session has ended
 * @param {() => boolean} deps.isForeground whether the window is in view (shorter poll interval)
 * @param {() => string | null} deps.visibleConversation the conversation that is open and in view, else null
 * @param {(conversationKey: string, interactionId: number, options?: { force?: boolean }) => Promise<any>} deps.markSeen
 *   records a read position
 * @param {(conversationKey: string) => number | null} deps.shownPosition the newest interaction the page has actually
 *   shown for that conversation (loaded history or the live turn), or null when it has shown none yet
 * @param {(conversationKey: string) => void} deps.requestReload asks the page to read the conversation's history again
 */
export function createAttentionWatcher({
  fetchAttention,
  post,
  onView = () => {},
  isForeground,
  visibleConversation,
  markSeen,
  shownPosition,
  requestReload,
  setTimer = setTimeout,
  clearTimer = clearTimeout,
}) {
  let stopped = true;
  let timer = null;
  let soon = null;
  let inFlight = null;
  let again = false;
  let failed = false;
  /** Keys of the previous good read; null until the first one. */
  let known = null;
  let lastItems = [];
  /** conversation key -> newest unread id a reload was already asked for (one request per id, not one per poll). */
  const reloadAsked = new Map();

  function schedule() {
    if (stopped) return;
    clearTimer(timer);
    timer = setTimer(() => {
      timer = null;
      void poll();
    }, failed || !isForeground() ? BACKGROUND_POLL_MS : FOREGROUND_POLL_MS);
  }

  // Replies to the conversation the owner is looking at count as read, but only up to what the page has shown: a
  // reply newer than that is not on screen yet, so it stays unread and the page is asked to read the history again.
  // Until the page has shown anything (history still loading, or failed) nothing is sent; loading it reports itself.
  function settleViewed(items) {
    const viewed = new Set();
    const open = visibleConversation();
    if (!open) return viewed;
    for (const item of items) {
      if (item?.kind !== "unread" || item.conversation_key !== open) continue;
      const key = itemKey(item);
      if (!key) continue;
      viewed.add(key);
      const shown = Number(shownPosition(open)) || 0;
      const id = Number(item.interaction_id);
      if (!shown || !(id > 0)) continue;
      if (id <= shown) {
        // The reply is finished (the Host lists it as unread) and on screen: even an id the Host once rounded down is sent.
        Promise.resolve(markSeen(open, id, { force: true })).catch(() => {});
        continue;
      }
      Promise.resolve(markSeen(open, shown)).catch(() => {});
      if ((reloadAsked.get(open) ?? 0) < id) {
        reloadAsked.delete(open);
        reloadAsked.set(open, id);
        while (reloadAsked.size > MAX_RELOAD_MEMORY) reloadAsked.delete(reloadAsked.keys().next().value);
        requestReload(open);
      }
    }
    return viewed;
  }

  function handle(view) {
    const counts = normalizeCounts(view?.counts);
    if (!counts) return;
    const items = Array.isArray(view.items) ? view.items.filter((item) => item && typeof item === "object") : [];
    lastItems = items;
    const viewed = settleViewed(items);
    const fresh = countNewItems(known, items, viewed);
    known = new Set(items.map(itemKey).filter(Boolean));
    onView(view);
    post(attentionMessage(counts, fresh));
  }

  // The session is gone: stop reading, and clear the badge once. Signing in loads the page again, which starts over.
  function signedOut() {
    if (stopped) return;
    stopAll();
    known = null;
    lastItems = [];
    onView(null);
    post(attentionMessage(ZERO_COUNTS, 0));
  }

  function stopAll() {
    stopped = true;
    clearTimer(timer);
    clearTimer(soon);
    timer = null;
    soon = null;
  }

  async function poll() {
    if (stopped) return;
    if (inFlight) {
      again = true;
      return;
    }
    clearTimer(timer);
    timer = null;
    inFlight = (async () => {
      try {
        const view = await fetchAttention();
        if (stopped) return;
        failed = false;
        handle(view);
      } catch (error) {
        if (error?.status === 401) signedOut();
        else failed = true;
      }
    })();
    await inFlight;
    inFlight = null;
    if (again && !stopped) {
      again = false;
      await poll();
      return;
    }
    schedule();
  }

  return {
    /** Starts reading now and keeps going until `stop()`. */
    start() {
      if (!stopped) return;
      stopped = false;
      void poll();
    },
    stop() {
      stopAll();
    },
    /** Reads now (the window came into view). */
    refresh() {
      void poll();
    },
    /** Reads shortly, once for any number of calls in that time. */
    refreshSoon() {
      if (stopped || soon !== null) return;
      soon = setTimer(() => {
        soon = null;
        void poll();
      }, REFRESH_DELAY_MS);
    },
    /** The open conversation or the window's visibility changed: settle replies from the last read, with no request. */
    recheck() {
      if (!stopped) settleViewed(lastItems);
    },
    isRunning() {
      return !stopped;
    },
  };
}
