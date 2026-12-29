// Console turn store: public registry/facade for parallel detached turns, status badges, and notifications.
// Pure DOM-free module: delegates frame reduction to ./turn-reducer.js and SSE transport to ./turn-transport.js.

import { api } from "../../core/api.js";
import { t } from "../../core/i18n.js";
import { seenTracker } from "../../core/seen.js";
import { keepsUnsaved } from "../../core/unsaved.js";
import { derivePromptTitle } from "./helpers.js";
import { notifications } from "./notifications.js";
import {
  TURN_STATUS,
  TURN_STATUS_META,
  isLiveTurnStatus,
  normalizeSessionLiveStatus,
} from "./turn-status.js";
import {
  createTurnRecord,
  mergeApprovals,
  trackReplayApprovals,
  applyResponseHeaders,
  applyTurnFrame,
  applyTurnListItem,
  applyRecordCompleted,
  applyRecordFailed,
} from "./turn-reducer.js";
import { runTurnStream } from "./turn-transport.js";

export { TURN_STATUS, TURN_STATUS_META, isLiveTurnStatus };

const entries = new Map();
const conversationListeners = new Map();
const statusListeners = new Set();
const completedTurnListeners = new Set();
const openConversationListeners = new Set();
// Newest interaction id of each conversation's loaded history, kept to tell the Host when the window comes back into view.
const historyTips = new Map();
const MAX_HISTORY_TIPS = 100;
const listedTitles = new Map(); // conversation key → the name the conversation list has for it
let openConversationKey = null;
const publishedStatuses = new Map();
let unwatchVisibility = null;
let completionSeq = 0;

// A turn sent and not yet accepted: the Host has no id for it, so it may not have the message either.
keepsUnsaved(() => [...entries.values()].some(({ record }) => !record.turnId && isLiveTurnStatus(record.status)));

function createEntry(record, overrides = {}) {
  return {
    record,
    unread: false,
    provisional: false,
    completedSeq: null,
    controller: new AbortController(),
    streaming: false,
    cancelRequested: false,
    cancelSent: false,
    cancelOrigin: undefined,
    authoritativePendingIds: null,
    unseenPendingIds: null,
    snapshotSeq: null,
    donePromise: null,
    ...overrides,
  };
}

function isOpenAndVisible(conversationKey) {
  return Boolean(conversationKey && openConversationKey === conversationKey && !notifications.isHidden());
}

/**
 * Marks the turn read here (this tab) and tells the Host how far the conversation has been read. A record that was
 * only seeded from the turn list (`_unstreamed`) is not on screen until the history is read again, so the Host is
 * told when that reload reports its history (`noteHistory`), not here.
 */
function markRecordRead(record) {
  if (!record) return;
  if (record.turnId) notifications.markTurnRead(record.turnId);
  if (!record._unstreamed) void seenTracker.mark(record.conversationKey, record.interactionId);
}

function notificationSubject(record, fallback) {
  const prompt = (record.prompt || "").trim().slice(0, 80);
  const title = record.title && record.title !== record.conversationKey ? record.title : null;
  return title || prompt || fallback;
}

/**
 * The conversation's title for a desktop toast, or null. The list knows it for turns this page did not send (queued,
 * woken, or running since before a reload) and after a rename. A new conversation is titled after its first prompt
 * until it has a title of its own: that stand-in is the message being sent, so it is not used.
 */
function conversationTitleOf(record) {
  const title = listedTitles.get(record.conversationKey) || record.title;
  if (!title || title === record.conversationKey || title === derivePromptTitle(record.prompt)) return null;
  return title;
}

function maybeNotifyBackground(record, kind, title, body, tag) {
  if (isOpenAndVisible(record.conversationKey)) return;
  notifications.show(title, {
    body,
    tag,
    kind,
    conversationKey: record.conversationKey,
    conversationTitle: conversationTitleOf(record),
    onClick: () => notifications.navigateToChat(record.conversationKey),
  });
}

function notifyConversation(conversationKey, isDelta) {
  const entry = entries.get(conversationKey);
  const listeners = conversationListeners.get(conversationKey);
  if (!entry || !listeners || !listeners.size) return;
  for (const listener of [...listeners]) {
    listener(entry.record, isDelta);
  }
}

function badgeStatus(entry) {
  if (!entry) return undefined;
  const { status } = entry.record;
  return isLiveTurnStatus(status) || (entry.unread && TURN_STATUS_META[status]?.badge)
    ? status
    : undefined;
}

function emitStatusIfChanged(key) {
  const status = badgeStatus(entries.get(key));
  if (publishedStatuses.get(key) === status) return;
  if (status === undefined) publishedStatuses.delete(key);
  else publishedStatuses.set(key, status);
  if (!statusListeners.size) return;
  const snapshot = turnStore.statuses();
  for (const listener of [...statusListeners]) listener(new Map(snapshot));
}

function syncCompletionSeq(entry) {
  if (!entry || isLiveTurnStatus(entry.record.status)) return;
  entry.record.cancelError = null;
  entry.completedSeq ??= ++completionSeq;
}

function emitAll(conversationKey, isDelta = false) {
  syncCompletionSeq(entries.get(conversationKey));
  notifyConversation(conversationKey, isDelta);
  emitStatusIfChanged(conversationKey);
}

async function requestCancel(entry) {
  const key = entry.record.conversationKey;
  const turnId = entry.record.turnId;
  if (!turnId || entry.cancelSent) return { cancelled: false, alreadyStopping: true };
  entry.cancelSent = true;
  entry.record.cancelError = null;
  entry.cancelRequested = false;
  entry.record.cancelling = true;
  emitAll(key);
  try {
    const response = await api.cancelTurn(turnId, entry.cancelOrigin);
    if (response?.cancelled === false) throw new Error(t("Could not stop the turn"));
    return response;
  } catch (err) {
    entry.cancelSent = false;
    entry.cancelRequested = false;
    entry.record.cancelling = false;
    entry.record.cancelError = err?.message || t("Could not stop turn");
    emitAll(key);
    throw err;
  }
}

function executeEffects(entry, effects) {
  const record = entry.record;
  for (const effect of effects) {
    if (effect.type === "trigger_cancel") {
      void requestCancel(entry).catch(() => {});
    } else if (effect.type === "notify_approval") {
      maybeNotifyBackground(
        record,
        effect.question ? "question" : "approval",
        effect.question ? t`Question from ${record.resolvedModel || record.model || t("the agent")}` : t("Approval required"),
        effect.question
          ? notificationSubject(record, t("The agent has a question"))
          : effect.title || notificationSubject(record, t("Tool approval needed")),
        `approval:${effect.requestId}`,
      );
    } else if (effect.type === "notify_failed") {
      const visible = isOpenAndVisible(record.conversationKey);
      entry.unread = !visible;
      if (visible) markRecordRead(record);
      maybeNotifyBackground(
        record,
        "failed",
        t("Turn failed"),
        effect.message,
        `failed:${record.turnId || record.conversationKey}`,
      );
    }
  }
}

function startStream(entry, openInitial) {
  const key = entry.record.conversationKey;
  entry.streaming = true;
  const promise = runTurnStream({
    openInitial,
    attach: (turnId, lastSeq, signal) => api.attachTurn(turnId, lastSeq, signal),
    getTurnId: () => entry.record.turnId,
    getLastSeq: () => entry.record.lastSeq,
    signal: entry.controller.signal,
    onHeaders: (response) => {
      const effects = applyResponseHeaders(entry, response);
      executeEffects(entry, effects);
      emitAll(key);
    },
    onFrame: (frame) => {
      const { record } = entry;
      const { status, text, thinking } = record;
      const result = applyTurnFrame(entry, frame);
      if (result.control !== "duplicate") {
        executeEffects(entry, result.effects);
        const isDelta = status === record.status && (text !== record.text || thinking !== record.thinking);
        emitAll(key, isDelta);
      }
      return result;
    },
    onComplete: () => {
      const visible = isOpenAndVisible(key);
      applyRecordCompleted(entry, visible ? TURN_STATUS.COMPLETED : TURN_STATUS.DONE_UNREAD);
      if (visible) {
        markRecordRead(entry.record);
      } else {
        const preview = (entry.record.text || "").trim().slice(0, 140) || notificationSubject(entry.record, t("Response ready"));
        maybeNotifyBackground(entry.record, "completed", t("Reply ready"), preview, `done:${entry.record.turnId || key}`);
      }
      emitAll(key);
    },
    onCancelled: () => {
      emitAll(key);
    },
    onFail: (err) => {
      const message = err?.message || String(err);
      const visible = isOpenAndVisible(key);
      applyRecordFailed(entry, message, { markUnread: !visible });
      // 断られたのか、応答が無かっただけかを見分けるのに使う (ファイルを付けた送信の後始末)。
      entry.record.errorStatus = err?.status ?? null;
      entry.record.errorData = err?.data ?? null;
      if (visible) markRecordRead(entry.record);
      maybeNotifyBackground(entry.record, "failed", t("Turn failed"), message, `failed:${entry.record.turnId || key}`);
      emitAll(key);
    },
  }).finally(() => {
    entry.streaming = false;
  });
  entry.donePromise = promise;
  return promise;
}

function seedEntryFromTurn(item) {
  const key = item.conversation_key;
  if (!key) return;
  const existing = entries.get(key);
  const live = isLiveTurnStatus(item.status);

  if (live) {
    if (!existing || existing.record.turnId !== item.turn_id) {
      const record = createTurnRecord({
        conversationKey: key,
        turnId: item.turn_id,
        interactionId: item.interaction_id ?? null,
        status: item.status,
        lastSeq: -1,
        model: item.model ?? null,
        startedAt: item.started_at ?? Date.now(),
        approvals: [],
        turnOrigin: item.turn_origin ?? null,
        wakeNotices: item.wake_notices ?? null,
    queued: item.queued ?? null,
      });
      applyTurnListItem(record, item);
      // Kept like a sent turn after it ends, so the list row does not drop back before the list is read again.
      const entry = createEntry(record, { provisional: true });
      trackReplayApprovals(entry, item.pending_approvals || [], item.last_seq);
      entries.set(key, entry);
    } else {
      existing.record.status = item.status;
      if (item.interaction_id !== undefined && item.interaction_id !== null) {
        existing.record.interactionId = item.interaction_id;
      }
      applyTurnListItem(existing.record, item);
      if (existing.streaming) {
        mergeApprovals(existing, item.pending_approvals || [], item.last_seq);
        existing.unseenPendingIds = null;
      } else {
        trackReplayApprovals(existing, item.pending_approvals || [], item.last_seq);
      }
    }
    emitAll(key);
    turnStore.attach({ conversationKey: key, turnId: item.turn_id });
    return;
  }

  if (existing && existing.record.turnId === item.turn_id) {
    if (applyTurnListItem(existing.record, item)) emitAll(key);
    return;
  }
  const normalizedStatus = normalizeSessionLiveStatus(item.status, item);
  if (
    normalizedStatus !== TURN_STATUS.COMPLETED
    && normalizedStatus !== TURN_STATUS.FAILED
    && normalizedStatus !== TURN_STATUS.STOPPED
  ) {
    return;
  }

  const visible = isOpenAndVisible(key);
  if (visible && item.turn_id) {
    notifications.markTurnRead(item.turn_id);
  }
  if (key === openConversationKey) {
    // 完了済みで SSE を購読しないターンは空本文で emitAll せず、履歴の再読込を依頼する。
    for (const listener of [...completedTurnListeners]) {
      listener(key, item);
    }
    return;
  }
  const seen = visible || (item.turn_id ? notifications.isTurnRead(item.turn_id) : false);
  const resolvedStatus = normalizedStatus === TURN_STATUS.COMPLETED && !seen
    ? TURN_STATUS.DONE_UNREAD
    : normalizedStatus;
  const record = createTurnRecord({
    conversationKey: key,
    turnId: item.turn_id,
    interactionId: item.interaction_id ?? null,
    status: resolvedStatus,
    lastSeq: item.last_seq ?? -1,
    model: item.model ?? null,
    startedAt: item.started_at ?? Date.now(),
    turnOrigin: item.turn_origin ?? null,
    wakeNotices: item.wake_notices ?? null,
    queued: item.queued ?? null,
  });
  record._unstreamed = true;
  applyTurnListItem(record, item);
  record.finishedAt = Date.now();
  const unread = normalizedStatus !== TURN_STATUS.STOPPED && !seen;
  const entry = createEntry(record, { unread });
  syncCompletionSeq(entry);
  entries.set(key, entry);
  emitStatusIfChanged(key);
}

export const turnStore = {
  start({ conversationKey, body, prompt = null, attachments = [], title = null }) {
    if (!conversationKey) throw new Error("conversationKey is required");
    const existing = entries.get(conversationKey);
    if (existing && isLiveTurnStatus(existing.record.status)) {
      throw new Error(t("A turn is already running for this conversation"));
    }
    notifications.requestPermissionOnce();

    const record = createTurnRecord({
      conversationKey,
      model: body?.model || null,
      project: body?.selection?.project ?? null,
      title,
      prompt,
      attachments,
    });
    const entry = createEntry(record, { provisional: true });
    entries.set(conversationKey, entry);
    emitAll(conversationKey);

    startStream(
      entry,
      (signal) => api.chatStream(body, { conversationKey, events: true, approvals: true, signal }),
    );
    return record;
  },

  attach({ conversationKey, turnId, afterSeq = null }) {
    if (!conversationKey || !turnId) throw new Error("conversationKey and turnId are required");
    const existing = entries.get(conversationKey);
    if (existing && existing.record.turnId === turnId && existing.streaming) {
      return existing.record;
    }

    const effectiveSeq = afterSeq !== null && afterSeq !== undefined
      ? afterSeq
      : (existing?.record.turnId === turnId ? existing.record.lastSeq : -1);

    const record = existing && existing.record.turnId === turnId
      ? existing.record
      : createTurnRecord({ conversationKey, turnId, lastSeq: effectiveSeq });
    record.lastSeq = effectiveSeq;

    const entry = existing && existing.record.turnId === turnId
      ? existing
      : createEntry(record);
    if (entry.controller.signal.aborted) {
      entry.controller = new AbortController();
    }
    entries.set(conversationKey, entry);
    emitAll(conversationKey);

    startStream(entry, null);
    return record;
  },

  get(conversationKey) {
    return entries.get(conversationKey)?.record || null;
  },

  subscribe(conversationKey, listener) {
    let set = conversationListeners.get(conversationKey);
    if (!set) {
      set = new Set();
      conversationListeners.set(conversationKey, set);
    }
    set.add(listener);
    return () => {
      set.delete(listener);
      if (set.size === 0) conversationListeners.delete(conversationKey);
    };
  },

  async stop(conversationKey, origin) {
    const entry = entries.get(conversationKey);
    if (!entry || !isLiveTurnStatus(entry.record.status)) return { cancelled: false };
    if (entry.cancelSent || entry.cancelRequested) {
      return { cancelled: false, alreadyStopping: true };
    }
    entry.cancelRequested = true;
    // Without a turn id yet, the request goes out later: say so in the Host's log.
    entry.cancelOrigin = origin && !entry.record.turnId ? { ...origin, deferred: true } : origin;
    entry.record.cancelling = true;
    emitAll(conversationKey);
    if (!entry.record.turnId) return { cancelled: true, pending: true };
    return requestCancel(entry);
  },

  statuses() {
    const statuses = new Map();
    for (const [key, entry] of entries) {
      const status = badgeStatus(entry);
      if (status !== undefined) statuses.set(key, status);
    }
    return statuses;
  },

  provisionalSessions() {
    const list = [];
    for (const [key, entry] of entries) {
      const rec = entry.record;
      const live = isLiveTurnStatus(rec.status);
      if (!live && !entry.provisional) continue;
      const fallbackTitle = derivePromptTitle(rec.prompt) || key;
      // Sent here: epoch ms. Picked up from the turn list: the Host's RFC 3339 string.
      const startedAt = typeof rec.startedAt === "string" ? Date.parse(rec.startedAt) : rec.startedAt;
      list.push({
        conversation_key: key,
        title: rec.title || fallbackTitle,
        model: rec.resolvedModel || rec.model || null,
        ...(rec.project && { project: rec.project }),
        last_seen_at: Number.isFinite(startedAt) ? new Date(startedAt).toISOString() : null,
        live_status: live ? rec.status : null,
        is_active: live,
      });
    }
    return list;
  },

  /** Remembers the names in a loaded page of the conversation list. */
  noteTitles(items) {
    for (const item of items) {
      const title = item?.custom_title || item?.auto_title || item?.title;
      if (item?.conversation_key && title) listedTitles.set(item.conversation_key, title);
    }
  },

  /** Capture a monotonic snapshot before starting an unfiltered sidebar session reload. */
  captureReloadSnapshot() {
    return { seq: completionSeq, startedAt: Date.now() };
  },

  /**
   * Clear provisional flags for non-live turns only when the reloaded session list
   * includes their conversation key or the turn ended before the reload started.
   */
  clearCompletedProvisionals(items = [], reloadSnapshot = null) {
    const presentKeys = new Set(
      (Array.isArray(items) ? items : [])
        .map((item) => (typeof item === "string" ? item : item?.conversation_key))
        .filter(Boolean),
    );
    const sinceSeq = typeof reloadSnapshot?.seq === "number" ? reloadSnapshot.seq : null;
    const reloadStartedAt = typeof reloadSnapshot?.startedAt === "number"
      ? reloadSnapshot.startedAt
      : (typeof reloadSnapshot === "number" ? reloadSnapshot : null);

    for (const [key, entry] of entries) {
      if (!entry.provisional || isLiveTurnStatus(entry.record.status)) continue;
      const inList = presentKeys.has(key);
      const endedBeforeReload = sinceSeq !== null && entry.completedSeq !== null
        ? entry.completedSeq <= sinceSeq
        : (reloadStartedAt !== null
          && typeof entry.record.finishedAt === "number"
          && entry.record.finishedAt < reloadStartedAt);
      if (inList || endedBeforeReload) {
        entry.provisional = false;
      }
    }
  },

  reconcileStopped(conversationKey, interactionId = null) {
    const entry = entries.get(conversationKey);
    if (!entry) return;
    if (interactionId != null && entry.record.interactionId != null && entry.record.interactionId !== interactionId) {
      return;
    }
    if (entry.record.status === TURN_STATUS.FAILED) {
      entry.record.status = TURN_STATUS.STOPPED;
      entry.record.error = null;
      entry.unread = false;
      emitAll(conversationKey);
    }
  },

  /** リロード等で prompt が空のまま復元されたライブレコードに履歴由来のプロンプトを補完する。 */
  hydratePrompt(conversationKey, prompt) {
    const entry = entries.get(conversationKey);
    if (!entry || entry.record.prompt || typeof prompt !== "string" || !prompt) return;
    entry.record.prompt = prompt;
  },

  markRead(conversationKey) {
    // Only called while the conversation is open and in view: what its loaded history shows is read.
    void seenTracker.mark(conversationKey, historyTips.get(conversationKey));
    const entry = entries.get(conversationKey);
    if (!entry) return;
    let changed = false;
    if (entry.unread) {
      entry.unread = false;
      changed = true;
    }
    if (entry.record.status === TURN_STATUS.DONE_UNREAD) {
      entry.record.status = TURN_STATUS.COMPLETED;
      changed = true;
    }
    if (!isLiveTurnStatus(entry.record.status) && entry.record.turnId) {
      markRecordRead(entry.record);
    }
    if (changed) emitAll(conversationKey);
  },

  onStatusChange(listener) {
    statusListeners.add(listener);
    return () => { statusListeners.delete(listener); };
  },

  onCompletedTurn(listener) {
    completedTurnListeners.add(listener);
    return () => { completedTurnListeners.delete(listener); };
  },

  /** The conversation that is open and in view right now, else null (the condition for "read here"). */
  visibleConversation() {
    return isOpenAndVisible(openConversationKey) ? openConversationKey : null;
  },

  /**
   * The newest interaction of `conversationKey` the page has actually shown: its loaded history, or the live turn it
   * draws. Null when the page has shown nothing of it yet (the history is still loading, or failed to load).
   */
  shownPosition(conversationKey) {
    const record = entries.get(conversationKey)?.record;
    const live = record && !record._unstreamed ? Number(record.interactionId) || 0 : 0;
    return Math.max(Number(historyTips.get(conversationKey)) || 0, live) || null;
  },

  /** Asks the open conversation's page to read its history again (a finished turn it does not show yet). */
  requestReload(conversationKey) {
    for (const listener of [...completedTurnListeners]) listener(conversationKey, null);
  },

  /** `listener()` runs when the open conversation changes (or closes). Returns the function that removes it. */
  onOpenConversation(listener) {
    openConversationListeners.add(listener);
    return () => { openConversationListeners.delete(listener); };
  },

  /**
   * The page loaded `conversationKey`'s history, whose newest turn is `interactionId`. In view, that makes the
   * conversation read up to it on the Host; out of view it is remembered for when the window comes back.
   */
  noteHistory(conversationKey, interactionId) {
    if (!conversationKey || !(Number(interactionId) > 0)) return;
    historyTips.delete(conversationKey);
    historyTips.set(conversationKey, interactionId);
    while (historyTips.size > MAX_HISTORY_TIPS) historyTips.delete(historyTips.keys().next().value);
    if (isOpenAndVisible(conversationKey)) void seenTracker.mark(conversationKey, interactionId);
  },

  setOpenConversation(conversationKey) {
    // Opening a conversation shows nothing of it until its history is loaded: forget what an earlier visit saw.
    if (conversationKey && conversationKey !== openConversationKey) historyTips.delete(conversationKey);
    openConversationKey = conversationKey || null;
    if (unwatchVisibility) {
      unwatchVisibility();
      unwatchVisibility = null;
    }
    if (openConversationKey) {
      unwatchVisibility = notifications.onVisibilityChange(() => {
        if (!notifications.isHidden() && openConversationKey) {
          this.markRead(openConversationKey);
        }
      });
      if (!notifications.isHidden()) {
        this.markRead(openConversationKey);
      }
    }
    for (const listener of [...openConversationListeners]) listener();
  },

  async decideApproval(conversationKey, requestId, decision, answers) {
    await (answers ? api.decideChatApproval(requestId, decision, answers) : api.decideChatApproval(requestId, decision));
    const entry = entries.get(conversationKey);
    if (!entry) return;
    entry.unseenPendingIds?.delete(requestId);
    const item = entry.record.approvals.find((a) => a.request_id === requestId);
    if (item) {
      item.decision = decision;
      if (answers) item.answers = answers;
    }
    if (
      entry.record.status === TURN_STATUS.AWAITING_APPROVAL
      && entry.record.approvals.every((a) => Boolean(a.decision))
    ) {
      entry.record.status = TURN_STATUS.RUNNING;
    }
    emitAll(conversationKey);
  },

  async syncActiveTurns() {
    if (typeof api.chatTurns !== "function") return [];
    let res;
    try {
      res = await api.chatTurns();
    } catch {
      return [];
    }
    const turns = Array.isArray(res?.turns) ? res.turns : [];
    for (const item of turns) {
      seedEntryFromTurn(item);
    }
    return turns;
  },

  forget(conversationKey) {
    const entry = entries.get(conversationKey);
    if (!entry) return;
    entry.controller.abort();
    entries.delete(conversationKey);
    emitStatusIfChanged(conversationKey);
  },

  _resetForTest() {
    for (const entry of entries.values()) {
      entry.controller.abort();
    }
    entries.clear();
    conversationListeners.clear();
    statusListeners.clear();
    completedTurnListeners.clear();
    openConversationListeners.clear();
    historyTips.clear();
    listedTitles.clear();
    openConversationKey = null;
    publishedStatuses.clear();
    completionSeq = 0;
    if (unwatchVisibility) {
      unwatchVisibility();
      unwatchVisibility = null;
    }
    notifications._resetForTest();
    seenTracker._resetForTest();
  },
};
