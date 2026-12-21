// Tells the Host how far the owner has read each conversation (`POST /admin/chat/seen`), so that the Host's count of
// unread conversations (the desktop app's badge) drops when a conversation is read in any browser or in the app.
//
// The Host moves a read position forward only and rounds it down to a finished turn, so the same or a smaller id
// never needs sending twice. This tracker remembers what the Host has accepted and does not send it again, and
// does not send an id the Host rounded down again until a larger one comes (or the caller knows the turn is finished).
// It is an addition to the per-tab `sessionStorage` marks in notifications.js, not a replacement: those answer
// "was this turn read in this tab" at once and offline, and drive the sidebar's unread dots, which the Host's
// per-conversation position cannot (it keeps no per-turn state and a finished turn is only listed for 60 seconds).

import { api } from "./api.js";

const REMEMBERED_CONVERSATIONS = 200;

function positiveId(value) {
  const number = Number(value);
  return Number.isSafeInteger(number) && number > 0 ? number : 0;
}

/**
 * @param {{ send?: (conversationKey: string, interactionId: number) => Promise<any>, limit?: number }} [deps]
 */
export function createSeenTracker({
  send = (key, id) => api.markChatSeen(key, id, { redirectOnUnauthorized: false }),
  limit = REMEMBERED_CONVERSATIONS,
} = {}) {
  /** conversation key -> highest id the Host confirmed (insertion order = least recently confirmed first). */
  const confirmed = new Map();
  /** conversation key -> id of a request on its way. */
  const inFlight = new Map();
  /** conversation key -> highest id the Host rounded down (that turn was not finished): not sent again as it is. */
  const declined = new Map();
  const listeners = new Set();

  function bounded(map) {
    while (map.size > limit) map.delete(map.keys().next().value);
  }

  function remember(key, id) {
    const known = confirmed.get(key) ?? 0;
    confirmed.delete(key);
    confirmed.set(key, Math.max(known, id));
    bounded(confirmed);
  }

  function decline(key, id) {
    const known = declined.get(key) ?? 0;
    declined.delete(key);
    declined.set(key, Math.max(known, id));
    bounded(declined);
  }

  return {
    /**
     * Marks `conversationKey` as read up to `interactionId`. Resolves to true when the Host newly confirmed the
     * position, false when nothing was sent (invalid, already confirmed or on its way, or an id the Host already
     * rounded down) or the Host did not move it: a failure, a missing conversation, or an id that is not a finished
     * turn (the Host rounds it down; that id is then not sent again until a larger one comes).
     * `force` sends an id the Host rounded down once more: for a caller that now knows the turn is finished.
     * Never rejects.
     */
    async mark(conversationKey, interactionId, { force = false } = {}) {
      if (typeof conversationKey !== "string" || !conversationKey) return false;
      const id = positiveId(interactionId);
      if (!id) return false;
      if ((confirmed.get(conversationKey) ?? 0) >= id || (inFlight.get(conversationKey) ?? 0) >= id) return false;
      if (!force && (declined.get(conversationKey) ?? 0) >= id) return false;
      inFlight.set(conversationKey, id);
      let accepted = false;
      try {
        const reply = await send(conversationKey, id);
        if (positiveId(reply?.seen_interaction_id) >= id) {
          remember(conversationKey, id);
          accepted = true;
        } else {
          decline(conversationKey, id);
        }
      } catch {
        // Offline, signed out or a missing conversation: the next view of the conversation tries again.
      } finally {
        if (inFlight.get(conversationKey) === id) inFlight.delete(conversationKey);
      }
      if (accepted) for (const listener of [...listeners]) listener(conversationKey, id);
      return accepted;
    },

    /** `listener(conversationKey, interactionId)` runs after each position the Host newly confirmed. */
    onConfirmed(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },

    _resetForTest() {
      confirmed.clear();
      inFlight.clear();
      declined.clear();
      listeners.clear();
    },
  };
}

/** The page's tracker. */
export const seenTracker = createSeenTracker();
