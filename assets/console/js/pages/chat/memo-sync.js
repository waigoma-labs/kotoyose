// Keeps the open conversation's memo current, without polling: it is read when the conversation changes, when a memo tool
// call or a turn ends, when the page comes back to the screen, and when the page root asks (`refresh`). Writes go through
// here too, so that an older answer never replaces a newer one.

import { api as consoleApi } from "../../core/api.js";
import { normalizeMemo, scanMemoCalls } from "./memo-model.js";
import { TURN_STATUS, isLiveTurnStatus, turnStore } from "./turn-store.js";

const FINISHED = new Set([TURN_STATUS.COMPLETED, TURN_STATUS.DONE_UNREAD]);
// The Host has a conversation once one of its turns is recorded: it says so with an id, or by the turn completing.
const recorded = (record) => record?.interactionId != null || FINISHED.has(record?.status);

/**
 * `getKey`: the open conversation's key (null: a new chat). `getUnsavedKey`: the key of a conversation this page has just
 * made, which the Host does not have until its first turn starts. `onState({ key, loading, available, items, open, error })`.
 */
export function createMemoSync({
  api = consoleApi, store = turnStore, getKey, getUnsavedKey = () => null, onState, isAlive = () => true,
  doc = globalThis.document,
}) {
  let key = null;
  let saved = false;
  let unsubscribe = null;
  let state = null;
  // Everything asked for before a change of conversation belongs to the old one.
  let epoch = 0;
  let reads = 0;
  // Moves when a write starts and when it ends: a read that saw it move may show the memo from before the write.
  let writeMark = 0;
  let writing = 0;
  let readAgain = false;
  let turn = { record: null, scanned: 0, calls: new Set(), live: false };

  function publish(next) {
    state = { ...state, ...next };
    onState(state);
  }

  const emptyState = () => ({ key, loading: false, available: false, items: [], open: 0, error: null });
  const show = (payload) => publish({ loading: false, available: true, error: null, ...normalizeMemo(payload) });
  const current = (asked) => asked === epoch && isAlive();

  async function refresh() {
    if (!key || !saved || !isAlive()) return;
    const asked = epoch;
    const order = ++reads;
    const mark = writeMark;
    let payload = null;
    let failure = null;
    try {
      payload = await api.chatMemo(key);
    } catch (error) {
      failure = error;
    }
    if (!current(asked) || order !== reads) return;
    if (mark !== writeMark) {
      if (writing) readAgain = true;
      else await refresh();
      return;
    }
    if (!failure) show(payload);
    else if (failure.status === 404) publish(emptyState());
    else publish({ loading: false, error: failure.message });
  }

  async function write(send) {
    const target = key;
    const asked = epoch;
    writeMark += 1;
    writing += 1;
    // Two writes at once: their answers may come back in either order, so the memo is read once both are done.
    if (writing > 1) readAgain = true;
    try {
      const payload = await send(target);
      if (current(asked)) show(payload);
    } finally {
      if (current(asked)) {
        writeMark += 1;
        writing -= 1;
        if (!writing && readAgain) {
          readAgain = false;
          void refresh();
        }
      }
    }
  }

  function watchTurn(record) {
    if (!record) return;
    if (!saved && recorded(record)) {
      saved = true;
      void refresh();
    }
    if (record !== turn.record) turn = { record, scanned: 0, calls: new Set(), live: turn.live };
    const events = record.events ?? [];
    let changed = false;
    if (events.length > turn.scanned) {
      changed = scanMemoCalls(events, turn.scanned, turn.calls);
      turn.scanned = events.length;
    }
    const live = isLiveTurnStatus(record.status);
    if (turn.live && !live) changed = true;
    turn.live = live;
    if (changed) void refresh();
  }

  /** Follows a change of conversation; cheap to call when nothing changed. */
  function sync() {
    const next = getKey() || null;
    if (state && next === key) return;
    unsubscribe?.();
    unsubscribe = null;
    key = next;
    epoch += 1;
    writing = 0;
    readAgain = false;
    const record = key ? store.get(key) : null;
    saved = Boolean(key) && (key !== getUnsavedKey() || recorded(record));
    // What the turn did before now is in the read below; only its unfinished calls are still of interest.
    turn = { record, scanned: record?.events?.length ?? 0, calls: new Set(), live: isLiveTurnStatus(record?.status) };
    if (record?.events) scanMemoCalls(record.events, 0, turn.calls);
    if (key) unsubscribe = store.subscribe(key, watchTurn);
    state = { ...emptyState(), loading: saved };
    onState(state);
    void refresh();
  }

  function onVisibility() {
    if (!doc.hidden) void refresh();
  }
  doc?.addEventListener?.("visibilitychange", onVisibility);

  return {
    sync,
    refresh,
    add: (item) => write((target) => api.addMemoItem(target, item)),
    update: (id, change) => write((target) => api.updateMemoItem(target, id, change)),
    remove: (id) => write((target) => api.deleteMemoItem(target, id)),
    clearDone: () => write((target) => api.clearDoneMemo(target)),
    cleanup() {
      epoch += 1;
      unsubscribe?.();
      unsubscribe = null;
      doc?.removeEventListener?.("visibilitychange", onVisibility);
    },
  };
}
