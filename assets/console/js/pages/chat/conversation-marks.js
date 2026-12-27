// What the Host says about each conversation (a waiting approval or question, an unread reply), and how that joins the
// tab's own turn records in the mark at the left of a conversation row. The tab only knows the turns it has seen
// running or that ended in the last minute; the Host knows them all, so a reply that finished while no page was open
// still shows as unread. Filled by attention-link.js. DOM-free.

import { t } from "../../core/i18n.js";
import { isLiveTurnStatus, TURN_STATUS, TURN_STATUS_META } from "./turn-status.js";

const MAX_SETTLED = 200;
const QUESTION_META = Object.freeze({ tone: "warning", label: t("Question waiting"), active: true, badge: true });

/** The Host's items as `conversation key -> { waiting, turnId, unread, failed }`. */
function marksFrom(items) {
  const marks = new Map();
  for (const item of Array.isArray(items) ? items : []) {
    const key = item?.conversation_key;
    if (typeof key !== "string" || !key) continue;
    const mark = marks.get(key) ?? { waiting: null, turnId: null, unread: 0, failed: false };
    if (item.kind === "approval" || item.kind === "question") {
      // One conversation can wait for both: the approval names the mark, as the turn's own status does.
      if (mark.waiting !== "approval") mark.waiting = item.kind;
      mark.turnId = item.turn_id ?? null;
    } else if (item.kind === "unread" && Number(item.interaction_id) > 0) {
      mark.unread = Number(item.interaction_id);
      mark.failed = item.status === "failed";
    } else {
      continue;
    }
    marks.set(key, mark);
  }
  return marks;
}

const signature = (marks) => JSON.stringify([...marks].sort(([a], [b]) => (a < b ? -1 : 1)));

export function createConversationMarks() {
  let marks = new Map();
  /** conversation key -> read position the Host confirmed, so that a read already on its way cannot undo it. */
  const settled = new Map();
  const listeners = new Set();

  function dropRead(target, key) {
    const mark = target.get(key);
    if (!mark?.unread || mark.unread > (settled.get(key) ?? 0)) return;
    if (mark.waiting) target.set(key, { ...mark, unread: 0, failed: false });
    else target.delete(key);
  }

  function replace(next) {
    if (signature(next) === signature(marks)) return;
    marks = next;
    for (const listener of [...listeners]) listener();
  }

  return {
    get: (key) => marks.get(key) ?? null,
    /** Takes one good answer of `GET /admin/chat/attention`. */
    update(view) {
      const next = marksFrom(view?.items);
      for (const key of [...next.keys()]) dropRead(next, key);
      replace(next);
    },
    /** The Host confirmed that `key` is read up to `interactionId`. */
    settle(key, interactionId) {
      const position = Math.max(settled.get(key) ?? 0, Number(interactionId) || 0);
      settled.delete(key);
      settled.set(key, position);
      while (settled.size > MAX_SETTLED) settled.delete(settled.keys().next().value);
      const next = new Map(marks);
      dropRead(next, key);
      replace(next);
    },
    clear() {
      settled.clear();
      replace(new Map());
    },
    /** `listener()` runs when any mark changed. Returns the function that removes it. */
    onChange(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
  };
}

/**
 * The state one row shows: `{ meta, running }`, `meta` being null for no mark.
 * Order: needs the owner (yellow), running (ring), failed or finished and unread (red or filled green).
 *
 * @param {string | null} status the tab's own status for the row
 * @param {ReturnType<ReturnType<typeof createConversationMarks>["get"]>} mark the Host's mark
 * @param {{ record?: { turnId?: string, status?: string } | null, inView?: boolean }} [context] the tab's turn record,
 *   and whether the conversation is open in a window the owner can see (its replies are being read right now)
 */
export function rowState(status, mark, { record = null, inView = false } = {}) {
  // The tab follows this very turn, so its record is newer than the Host's last answer (an approval just given here).
  const followed = Boolean(record && (isLiveTurnStatus(record.status) || (mark?.turnId && record.turnId === mark.turnId)));
  const waiting = mark?.waiting && (!followed || status === TURN_STATUS.AWAITING_APPROVAL) ? mark.waiting : null;
  if (waiting) {
    return { meta: waiting === "question" ? QUESTION_META : TURN_STATUS_META[TURN_STATUS.AWAITING_APPROVAL], running: true };
  }
  const own = status ? TURN_STATUS_META[status] : null;
  if (own?.badge) return { meta: own, running: own.active };
  if (mark?.unread && !inView) {
    return { meta: TURN_STATUS_META[mark.failed ? TURN_STATUS.FAILED : TURN_STATUS.DONE_UNREAD], running: false };
  }
  return { meta: null, running: false };
}

/** The page's marks. */
export const conversationMarks = createConversationMarks();
