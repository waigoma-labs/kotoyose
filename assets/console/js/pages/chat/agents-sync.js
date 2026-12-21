// ページ表示中に 3 秒ごとへ裏の子エージェント状態と自動起動ターンを同期する。

import { api } from "../../core/api.js";
import { decisionsSignature, shouldFetchDecisions, wakeAction } from "./agents-model.js";
import { isLiveTurnStatus, turnStore } from "./turn-store.js";

const DEFAULT_INTERVAL_MS = 3000;
// 走っている子がいる間に、判断の履歴を取り直す間隔 (子の状態が変わらなくても、判断役が許した分が増える)。
const DECISIONS_MIN_INTERVAL_MS = 9000;
const DECISIONS_LIMIT = 100;

function isPageHidden() {
  return globalThis.document?.hidden === true;
}

export function createAgentsSync({
  getConversationKey,
  getKnownTurnIds,
  markTurnKnown,
  onSummary,
  onConversationAgents,
  onCommands,
  isCommandsWanted,
  onDecisions,
  isDecisionsWanted,
  now = Date.now,
  onReloadConversation,
  onQueue,
  isAlive,
  intervalMs = DEFAULT_INTERVAL_MS,
}) {
  let timer = null;
  let stopped = false;
  let inFlight = null;
  let pollRequested = false;
  let listeningVisibility = false;
  let decisionsKey = null;
  let decisionsSignatureSeen = "";
  let decisionsAt = 0;
  // 会話を替えるたびに進める。進んだあとに届いた判断の履歴は、前の会話のものとして捨てる。
  let decisionsEpoch = 0;

  function clearTimer() {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  }

  function schedule() {
    clearTimer();
    if (stopped || !isAlive() || isPageHidden()) return;
    timer = setTimeout(() => {
      timer = null;
      void pollOnce();
    }, intervalMs);
  }

  function buildSummaryEntry(conversations, key, detail) {
    const base = conversations && key ? conversations[key] : null;
    if (!base && !detail) return null;
    return {
      ...(base || {}),
      ...(detail && detail.parent_turn_id !== undefined ? { parent_turn_id: detail.parent_turn_id } : {}),
    };
  }

  function collectLiveTurnIds(key) {
    const live = new Set();
    if (!key) return live;
    const rec = turnStore.get(key);
    if (rec?.turnId && !rec._unstreamed) {
      if (isLiveTurnStatus(rec.status)) {
        live.add(rec.turnId);
      } else {
        markTurnKnown?.(rec.turnId);
      }
    }
    return live;
  }

  // 裏のコマンドの一覧。会話にコマンドがあり (detail.commands)、パネルが開いているときだけ取る。
  // コマンドが無くなった会話は、残っている表示を空にする。
  async function syncCommands(key, detail) {
    if (!detail || typeof onCommands !== "function") return;
    if (!(Number(detail.commands) > 0)) {
      onCommands(key, null);
      return;
    }
    if (!isCommandsWanted?.() || typeof api.chatCommands !== "function") return;
    try {
      const list = await api.chatCommands(key);
      if (stopped || !isAlive() || getConversationKey() !== key) return;
      onCommands(key, list);
    } catch {
      // 一覧が取れなくても、委譲の子の同期は続ける。次の周期でやり直す。
    }
  }

  function resetDecisions() {
    decisionsEpoch += 1;
    decisionsKey = null;
    decisionsSignatureSeen = "";
    decisionsAt = 0;
  }

  // 子の承認の判断の履歴。パネルが開いていて、見える子がいる (= 記録がありうる) ときだけ、会話ごと 1 回の問い合わせで取る。
  async function syncDecisions(key, detail) {
    if (!detail || typeof onDecisions !== "function") return;
    if (decisionsKey !== key) {
      resetDecisions();
      decisionsKey = key;
    }
    if (!decisionsSignature(detail)) {
      if (decisionsSignatureSeen) onDecisions(key, null);
      decisionsSignatureSeen = "";
      return;
    }
    if (!isDecisionsWanted?.() || typeof api.approvalDecisions !== "function") return;
    const at = now();
    if (!shouldFetchDecisions(detail, decisionsSignatureSeen, decisionsAt, at, DECISIONS_MIN_INTERVAL_MS)) return;
    const signature = decisionsSignature(detail);
    const epoch = decisionsEpoch;
    try {
      const list = await api.approvalDecisions({ conversation: key, limit: DECISIONS_LIMIT });
      if (stopped || !isAlive() || getConversationKey() !== key || epoch !== decisionsEpoch) return;
      decisionsSignatureSeen = signature;
      decisionsAt = at;
      onDecisions(key, list);
    } catch {
      // 履歴が取れなくても子の一覧は出す。次の周期でやり直す。
    }
  }

  async function syncWakeState(key, summaryEntry) {
    if (!key || !summaryEntry) return;
    const knownTurnIds = getKnownTurnIds?.() || new Set();
    const liveTurnIds = collectLiveTurnIds(key);
    const action = wakeAction(summaryEntry, knownTurnIds, liveTurnIds);
    const wakeId = summaryEntry.last_wake?.turn_id || null;

    if (action === "sync") {
      await turnStore.syncActiveTurns();
      if (stopped || !isAlive() || getConversationKey() !== key) return;
      const afterRec = turnStore.get(key);
      if (
        wakeId
        && !getKnownTurnIds?.()?.has(wakeId)
        && (!afterRec || afterRec.turnId !== wakeId || afterRec._unstreamed)
        && !isLiveTurnStatus(afterRec?.status)
      ) {
        const reloaded = await onReloadConversation?.(key, wakeId);
        if (reloaded !== false) markTurnKnown?.(wakeId);
      }
      return;
    }

    if (action === "reload") {
      const reloaded = await onReloadConversation?.(key, wakeId);
      if (reloaded !== false && wakeId) {
        markTurnKnown?.(wakeId);
      }
    }
  }

  async function pollOnce() {
    if (stopped || !isAlive() || isPageHidden()) return;
    if (inFlight) {
      pollRequested = true;
      return inFlight;
    }

    clearTimer();
    const key = getConversationKey();
    inFlight = (async () => {
      try {
        const [summaryRes, detailRes] = await Promise.allSettled([
          typeof api.agentsSummary === "function" ? api.agentsSummary() : Promise.resolve(null),
          key && typeof api.conversationAgents === "function"
            ? api.conversationAgents(key)
            : Promise.resolve(null),
        ]);
        if (stopped || !isAlive()) return;

        const conversations = summaryRes.status === "fulfilled" && summaryRes.value
          ? (summaryRes.value.conversations || {})
          : null;
        if (conversations) {
          onSummary?.(conversations);
        }

        const detail = detailRes.status === "fulfilled" ? detailRes.value : null;
        if (key && getConversationKey() === key) {
          if (detail) {
            onConversationAgents?.(key, detail);
          }
          // 追加メッセージのキューも同じ周期で引く (別の端末で積んだ分や、Host が流した分を拾う)。
          onQueue?.(key);
          const entry = buildSummaryEntry(conversations, key, detail);
          // The command list must not hold back the wake sync (a reload), nor the other way round.
          await Promise.all([syncWakeState(key, entry), syncCommands(key, detail), syncDecisions(key, detail)]);
        }
      } catch {
        // 一時的な通信エラーは次の周期まで無視して維持する。
      } finally {
        inFlight = null;
        if (!stopped && isAlive()) {
          if (pollRequested) {
            pollRequested = false;
            void pollOnce();
          } else {
            schedule();
          }
        }
      }
    })();

    return inFlight;
  }

  function onVisibilityChange() {
    if (stopped || !isAlive()) return;
    if (isPageHidden()) {
      clearTimer();
    } else {
      refreshNow();
    }
  }

  function start() {
    if (stopped) return;
    if (!listeningVisibility && typeof globalThis.document?.addEventListener === "function") {
      globalThis.document.addEventListener("visibilitychange", onVisibilityChange);
      listeningVisibility = true;
    }
    void pollOnce();
  }

  function refreshNow() {
    if (stopped || !isAlive()) return;
    clearTimer();
    void pollOnce();
  }

  function cleanup() {
    stopped = true;
    pollRequested = false;
    clearTimer();
    if (listeningVisibility && typeof globalThis.document?.removeEventListener === "function") {
      globalThis.document.removeEventListener("visibilitychange", onVisibilityChange);
      listeningVisibility = false;
    }
  }

  return { start, refreshNow, cleanup, resetDecisions };
}
