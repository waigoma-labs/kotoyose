// Keeps the open conversation's side chat: it is read when the panel comes on screen (and when the conversation under it
// changes), questions are streamed here, and a turn found running is reattached. It never registers with the turn
// store, so a side turn moves no list row, unread mark, notification or title. Nothing is polled.

import { api as consoleApi } from "../../core/api.js";
import { keepsUnsaved } from "../../core/unsaved.js";
import { loadSideWeb, saveSideWeb } from "./chat-preferences.js";
import { isTooLong, mergeTurns, sameSelection, settleSideChoice, sideTools } from "./side-model.js";
import { applyResponseHeaders, applyTurnFrame, createTurnRecord } from "./turn-reducer.js";
import { TURN_STATUS } from "./turn-status.js";
import { turnStore } from "./turn-store.js";
import { RECONNECT_DELAYS_MS, runTurnStream } from "./turn-transport.js";

const DRAFT_PREFIX = "kotoyose.chat.sideDraft.";
// The model picked and not yet used by a question, per conversation. A reload keeps it.
const CHOICE_PREFIX = "kotoyose.chat.sideModel.";
const STOP_ORIGIN = Object.freeze({ source: "side_chat" });
// The answer did not come from the Host, so whether it has the question is unknown.
const UNANSWERED = new Set([0, 502, 503, 504]);
const WAITS_FOR_PARENT = new Set(["side_parent_not_ready", "side_parent_not_found"]);
// Questions sent and not yet accepted, a list per conversation key. They outlive the page's view of a conversation, so
// that a send with no answer is asked again under the same request id and never twice.
const unconfirmed = new Map();

// Closing the window drops those questions and every conversation's side draft (both live in the tab).
keepsUnsaved(() => {
  if (unconfirmed.size) return true;
  const storage = defaultStorage();
  for (let index = 0; index < (storage?.length ?? 0); index += 1) {
    if (storage.key(index)?.startsWith(DRAFT_PREFIX)) return true;
  }
  return false;
});

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// The Host has a conversation once one of its turns is recorded.
const recorded = (record) => record?.interactionId != null
  || record?.status === TURN_STATUS.COMPLETED || record?.status === TURN_STATUS.DONE_UNREAD;

/** What of the main conversation's turn can change whether it may be asked about. */
const progressOf = (record) => (record
  ? `${record.status}|${record.interactionId}|${Boolean(record.runTarget)}|${Boolean(record.text || record.thinking || record.events?.length)}`
  : "");

function defaultRequestId() {
  return globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
}

function defaultStorage() {
  try {
    return globalThis.sessionStorage ?? null;
  } catch {
    return null;
  }
}

/**
 * `getKey`: the open conversation's key (null: a new chat). `getUnsavedKey`: the key of a conversation this page has just
 * made, which the Host does not have until its first turn starts. `onState` gets
 * `{ key, phase, supported, reason, sideKey, turns, running, stopping, resetting, draft, draftVersion, sendError,
 * loadError, model, choice, web }` where `phase` is "none" (new chat), "unsaved", "loading" or "ready". `draftVersion` moves
 * when the box must take `draft`; `model` and `choice` are as side-model.js describes them; `web` is
 * whether questions may search the web where their model can.
 */
export function createSideSync({
  api = consoleApi, store = turnStore, getKey, getUnsavedKey = () => null, onState, isAlive = () => true,
  pending = unconfirmed, storage = defaultStorage(), delays = RECONNECT_DELAYS_MS, newRequestId = defaultRequestId,
}) {
  let key;
  let saved = false;
  let shown = false;
  let unsubscribe = null;
  let progress = "";
  // Everything asked for before a change of conversation belongs to the old one.
  let epoch = 0;
  // Moves when a read starts and when a turn is followed: an older read says nothing about either.
  let reads = 0;
  // The turn being streamed: `{ entry, record, controller, stopRequested, stopSent }`.
  let stream = null;
  // Turns whose stream could not be followed: not reattached until the owner asks or comes back.
  const gaveUp = new Set();
  let frame = null;
  let draftVersion = 0;
  const state = {
    phase: "none", supported: false, reason: null, sideKey: null, turns: [], draft: "", stopping: false,
    resetting: false, sendError: null, loadError: null, model: null, choice: null,
    web: loadSideWeb(),
  };

  function emit() {
    onState({ ...state, key, turns: [...state.turns], running: Boolean(stream), draftVersion });
  }

  // Text that keeps coming in shares a paint.
  function emitSoon() {
    if (typeof globalThis.requestAnimationFrame !== "function") return emit();
    if (frame !== null) return undefined;
    frame = globalThis.requestAnimationFrame(() => {
      frame = null;
      emit();
    });
    return undefined;
  }

  function readDraft() {
    try {
      return (key && storage?.getItem(DRAFT_PREFIX + key)) || "";
    } catch {
      return "";
    }
  }

  function setDraft(text) {
    state.draft = text;
    if (!key) return;
    try {
      if (text) storage?.setItem(DRAFT_PREFIX + key, text);
      else storage?.removeItem(DRAFT_PREFIX + key);
    } catch {
      // Quota or private mode: the text is still in the box.
    }
  }

  function readChoice() {
    try {
      const stored = JSON.parse((key && storage?.getItem(CHOICE_PREFIX + key)) || "null");
      return typeof stored?.model === "string" ? stored : null;
    } catch {
      return null;
    }
  }

  function setChoice(choice, target = key) {
    if (target === key) state.choice = choice;
    if (!target) return;
    try {
      if (choice) storage?.setItem(CHOICE_PREFIX + target, JSON.stringify(choice));
      else storage?.removeItem(CHOICE_PREFIX + target);
    } catch {
      // Quota or private mode: the choice holds while the page does.
    }
  }

  /** Puts `text` into the box, over what the panel shows. */
  function replaceDraft(text) {
    setDraft(text);
    draftVersion += 1;
  }

  /** Stops following the turn. The Host goes on with it. */
  function drop() {
    stream?.controller.abort();
    stream = null;
    state.stopping = false;
  }

  // `selection` is the model sent with the question (null: whatever the side chat runs) and `web` whether it may search
  // the web; a resend sends the same.
  const unsentTurn = ({ requestId, question, selection = null, web = false }) => ({
    id: requestId, requestId, question, selection, web, response: "", status: "unsent", error: null, record: null,
  });

  function forget(target, requestId) {
    const left = (pending.get(target) ?? []).filter((waiting) => waiting.requestId !== requestId);
    if (left.length) pending.set(target, left);
    else pending.delete(target);
  }

  function apply(payload) {
    Object.assign(state, {
      phase: "ready", loadError: null, supported: Boolean(payload?.supported), reason: payload?.reason ?? null,
      sideKey: payload?.side_conversation_key ?? null, model: payload?.model ?? null,
    });
    setChoice(settleSideChoice(state.model, state.choice));
    if (stream) return emit();
    const local = state.turns;
    state.turns = mergeTurns(local, payload?.turns ?? []);
    if (state.reason?.code === "side_parent_not_found") pending.delete(key);
    for (const waiting of pending.get(key) ?? []) {
      if (state.turns.some((turn) => turn.requestId === waiting.requestId)) forget(key, waiting.requestId);
      else state.turns.push(local.find((turn) => turn.requestId === waiting.requestId) ?? unsentTurn(waiting));
    }
    const running = state.turns.findLast((turn) => turn.status === "in_progress");
    if (running && payload?.turn_id && !gaveUp.has(running.id)) follow(running, { turnId: payload.turn_id });
    for (const turn of state.turns) {
      if (turn.status === "in_progress" && turn !== stream?.entry) turn.status = "lost";
    }
    return emit();
  }

  async function refresh() {
    if (!key || !saved || !shown || state.resetting || !isAlive()) return;
    const asked = epoch;
    const order = ++reads;
    let payload = null;
    let failure = null;
    try {
      payload = await api.sideChat(key);
    } catch (error) {
      failure = error;
    }
    if (asked !== epoch || order !== reads || !isAlive()) return;
    if (!failure) {
      apply(payload);
      return;
    }
    state.loadError = failure.message;
    emit();
  }

  async function cancel(live) {
    if (live.stopSent || !live.record.turnId) return;
    live.stopSent = true;
    try {
      const answer = await api.cancelTurn(live.record.turnId, STOP_ORIGIN);
      if (answer?.cancelled === false) throw new Error("the answer is not running any more");
    } catch (error) {
      if (stream !== live) return;
      live.stopSent = false;
      live.stopRequested = false;
      state.stopping = false;
      state.sendError = `Could not stop: ${error.message}`;
      emit();
    }
  }

  function finish(live, status) {
    if (stream !== live) return;
    stream = null;
    state.stopping = false;
    Object.assign(live.entry, {
      status, response: live.record.text, error: status === "failed" ? live.record.error : null,
    });
    emit();
  }

  /** The POST got no stream: whether the Host has the question decides what the panel shows. */
  async function sendFailed(live, error) {
    const asked = epoch;
    let payload = null;
    try {
      payload = await api.sideChat(key);
    } catch {
      // Unknown: handled below as it stands.
    }
    if (stream !== live || asked !== epoch) return;
    stream = null;
    state.stopping = false;
    const { entry } = live;
    entry.record = null;
    const has = payload?.turns?.some((turn) => turn.request_id === entry.requestId);
    if (has) {
      forget(key, entry.requestId);
    } else if (error.status >= 400 && error.status < 500 && error.data?.error?.code !== "side_duplicate_request") {
      forget(key, entry.requestId);
      state.turns = state.turns.filter((turn) => turn !== entry);
      if (!state.draft) replaceDraft(entry.question);
      state.sendError = error.message;
    } else {
      entry.status = "unsent";
      state.sendError = error.message;
    }
    if (payload) apply(payload);
    else emit();
  }

  /** Reads the answer once after its stream was given up. */
  function streamLost(live) {
    stream = null;
    state.stopping = false;
    gaveUp.add(live.entry.id);
    live.entry.status = "lost";
    emit();
    void refresh();
  }

  async function post(target, entry, signal) {
    const body = {
      text: entry.question, request_id: entry.requestId, ...(entry.selection && { selection: entry.selection }),
      ...(entry.web && { web_search: true }),
    };
    for (let attempt = 0; ; attempt += 1) {
      try {
        return await api.askSideChat(target, body, { signal });
      } catch (error) {
        if (signal.aborted || !UNANSWERED.has(error.status) || attempt >= delays.length) throw error;
        await pause(delays[attempt]);
        if (signal.aborted) throw error;
      }
    }
  }

  /** Streams `entry`: a running turn (`turnId`), or with no turn id the question itself, which is then sent. */
  function follow(entry, { turnId = null } = {}) {
    const target = key;
    const sending = turnId === null;
    const controller = new AbortController();
    const record = createTurnRecord({ conversationKey: target, turnId });
    // What the turn reducer keeps beside a record; a side turn has no approvals to track.
    const reducer = { record, snapshotSeq: null, unseenPendingIds: null, authoritativePendingIds: null };
    const live = { entry, record, controller, stopRequested: false, stopSent: false };
    stream = live;
    reads += 1;
    Object.assign(entry, { status: "in_progress", record, response: "", error: null });
    emit();
    void runTurnStream({
      openInitial: sending ? (signal) => post(target, entry, signal) : null,
      attach: (id, after, signal) => api.attachTurn(id, after, signal),
      getTurnId: () => record.turnId,
      getLastSeq: () => record.lastSeq,
      signal: controller.signal,
      delays,
      onHeaders: (response) => {
        if (sending) forget(target, entry.requestId);
        if (stream !== live) return;
        // Accepted: the side chat now runs what was sent. A model picked meanwhile is for the next question.
        if (sending && entry.selection) {
          if (state.model) state.model = { ...state.model, current: entry.selection };
          if (sameSelection(state.choice, entry.selection)) setChoice(null);
        }
        applyResponseHeaders(reducer, response);
        state.sideKey = response.headers?.get?.("x-conversation-key") ?? state.sideKey;
        if (live.stopRequested) void cancel(live);
        emit();
      },
      onFrame: (event) => {
        if (stream !== live) return { control: "cancelled" };
        const result = applyTurnFrame(reducer, event);
        if (result.control === "ok") {
          entry.response = record.text;
          if (live.stopRequested) void cancel(live);
          emitSoon();
        }
        return result;
      },
      onComplete: () => finish(live, "completed"),
      onCancelled: () => finish(live, "stopped"),
      onFail: (error) => {
        if (stream !== live) return;
        if (sending && !record.turnId) void sendFailed(live, error);
        else streamLost(live);
      },
    }).then(() => {
      // An error frame ends the stream without a callback.
      if (record.status === TURN_STATUS.FAILED) finish(live, "failed");
    });
  }

  const newQuestion = (question) => unsentTurn({
    requestId: newRequestId(), question, selection: state.choice, web: state.web && sideTools(state.model, state.choice).web,
  });
  const canAsk = () => Boolean(key) && state.phase === "ready" && state.supported && !stream && !state.resetting;

  function ask(entry) {
    state.sendError = null;
    forget(key, entry.requestId);
    const { requestId, question, selection, web } = entry;
    pending.set(key, [...(pending.get(key) ?? []), { requestId, question, selection, web }]);
    follow(entry);
  }

  function watchParent(record) {
    if (!record) return;
    const next = progressOf(record);
    if (!saved && recorded(record)) {
      saved = true;
      progress = next;
      state.phase = "loading";
      emit();
      void refresh();
      return;
    }
    if (next === progress) return;
    progress = next;
    if (WAITS_FOR_PARENT.has(state.reason?.code)) void refresh();
  }

  return {
    /** Follows a change of conversation; cheap to call when nothing changed. */
    sync() {
      const next = getKey() || null;
      if (next === key) return;
      unsubscribe?.();
      unsubscribe = null;
      drop();
      epoch += 1;
      key = next;
      const record = key ? store.get(key) : null;
      saved = Boolean(key) && (key !== getUnsavedKey() || recorded(record));
      progress = progressOf(record);
      gaveUp.clear();
      Object.assign(state, {
        phase: !key ? "none" : saved ? "loading" : "unsaved", supported: false, reason: null, sideKey: null, turns: [],
        resetting: false, sendError: null, loadError: null, model: null,
      });
      state.draft = readDraft();
      state.choice = readChoice();
      draftVersion += 1;
      if (key) unsubscribe = store.subscribe(key, watchParent);
      emit();
      void refresh();
    },
    /** Whether the panel is on screen; each time it comes there the side chat is read again. */
    setShown(next) {
      if (next === shown) return;
      shown = next;
      if (!shown) return;
      gaveUp.clear();
      void refresh();
    },
    refresh,
    reconnect() {
      gaveUp.clear();
      return refresh();
    },
    setDraft,
    /** The model for the next question and after (null: keep what the side chat runs). A running answer keeps its own. */
    choose(choice) {
      setChoice(choice);
      state.sendError = null;
      emit();
    },
    /** Allows web search for the next questions, in every conversation of this browser. */
    setWeb(on) {
      state.web = on;
      saveSideWeb(on);
      emit();
    },
    /** Sends a question; false when it was not taken (nothing to say, not available, one is running, too long). */
    async send(text) {
      const question = String(text).trim();
      if (!question || !canAsk()) return false;
      if (isTooLong(question)) {
        state.sendError = "That question is too long (32 KB at most).";
        emit();
        return false;
      }
      replaceDraft("");
      const entry = newQuestion(question);
      state.turns = [...state.turns, entry];
      ask(entry);
      return true;
    },
    /** A failed question is asked anew; an unconfirmed one is sent again under its own request id. */
    async retry(id) {
      const found = state.turns.find((turn) => turn.id === id);
      if (!found || !canAsk()) return;
      if (found.status === "unsent") {
        ask(found);
        return;
      }
      const entry = newQuestion(found.question);
      state.turns = [...state.turns, entry];
      ask(entry);
    },
    async stop() {
      if (!stream || state.stopping) return;
      state.stopping = true;
      state.sendError = null;
      stream.stopRequested = true;
      emit();
      await cancel(stream);
    },
    /** Deletes this side chat (the Host stops a running answer first). */
    async reset() {
      if (!key || !saved || state.resetting) return;
      const asked = epoch;
      const target = key;
      drop();
      reads += 1;
      state.resetting = true;
      state.sendError = null;
      emit();
      try {
        await api.deleteSideChat(target);
        pending.delete(target);
        // A new side chat starts from the main conversation's model again.
        setChoice(null, target);
        if (asked !== epoch) return;
        state.turns = [];
        state.sideKey = null;
        state.model = null;
      } catch (error) {
        if (asked !== epoch) return;
        state.sendError = `Could not start a new side chat: ${error.message}`;
      }
      state.resetting = false;
      emit();
      await refresh();
    },
    cleanup() {
      epoch += 1;
      drop();
      unsubscribe?.();
      unsubscribe = null;
    },
  };
}
