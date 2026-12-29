import { stripNotices } from "./agent-notice.js";
import { rewindButton, startDraftConversation } from "./rewind.js";
import { rewindFields } from "./rewind-model.js";
import { forkFields, withHandoffConsent } from "./handoff-divider-model.js";
import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { errorLine } from "../../components/states.js";
import { rowMeta } from "../../components/list.js";
import { durationLabel, tokenPair } from "../../core/format.js";
import { runTargetLabel, derivePromptTitle, handoffBlockedReason, newConversationKey, replaceChatHash, savePreferredModel } from "./helpers.js";
import { composeOutgoingContent } from "./attachments.js";
import { fileIds, fileItems, filesUnchanged, SEND_CHANGED_TEXT } from "./file-attachment-model.js";
import { currentRefusal, currentTarget, noteHasFiles, noteHistoryRefusal } from "./file-attachments.js";
import { isConfirming, watchSend } from "./file-send.js";
import { sameSelection } from "./draft-store.js";
import { watchSentDraft } from "./draft.js";
import { buildHeadDividers, buildPendingCard, headDividersKey } from "./timeline.js";
import { closeImageLightbox } from "../../components/image-lightbox.js";
import { buildSegmentView } from "./segment-view.js";
import { userMessageParts } from "./message-attachments.js";
import { buildUserMessage } from "./user-message.js";
import { buildLiveIndicator } from "./live-indicator.js";
import { buildTurnTail } from "./turn-tail.js";
import { requestFields, runTarget, validateSelection } from "./selection/selection-model.js";
import { turnStore, isLiveTurnStatus } from "./turn-store.js";
import { isFirstTitleTurn, titleTurnOfRecord } from "./title-poll.js";

/** Clear the composer after a message is taken from it. */
function clearComposer(chat) {
  chat.attachments = [];
  chat.textarea.value = "";
  chat.fitTextarea?.();
  chat.renderAttachments();
}

function turnMetaRow({ model, resolvedModel, usage, elapsed, sessionEvent }) {
  return rowMeta([
    [model, resolvedModel].filter((name, index, all) => name && !name.startsWith("adhoc:") && all.indexOf(name) === index).join(" → ") || null,
    usage ? el("span", { class: "mono" }, tokenPair(usage.prompt_tokens, usage.completion_tokens)) : null,
    el("span", { class: "mono" }, durationLabel(elapsed)),
    sessionEvent ? el("span", { class: "place-tag" }, sessionEvent) : null,
  ]);
}

function startTurn(conversationKey, fields, content, prompt, attachments, title, files) {
  turnStore.start({
    conversationKey,
    body: { ...fields, stream: true, messages: [{ role: "user", content }], ...(files.length ? { files } : {}) },
    prompt,
    attachments,
    title,
  });
}

/** Fork が会話を移す前の、元の会話の画面の状態。 */
const FORK_SOURCE_FIELDS = [
  "conversationKey", "sourceProvider", "sourceRuntimeSessionId", "handoff", "rewindContext", "sessionLastModel",
  "lastRunTarget", "sessionTitle", "sessionCustomTitle", "sessionAutoTitle", "turns",
];
const forkSource = (chat) => Object.fromEntries(FORK_SOURCE_FIELDS.map((name) => [name, chat[name]]));

/** 送れなかった Fork を取り消し、元の会話に送った分を戻す (次の Send はまた Fork になる)。 */
function returnToSource(chat, source, content) {
  Object.assign(chat, source, { pendingHandoff: null, attachments: content.attachments });
  chat.textarea.value = content.text;
  chat.fitTextarea?.();
  turnStore.setOpenConversation(chat.conversationKey);
  chat.resetPanels?.();
  chat.sessionEvents?.setTurns(chat.turns);
  chat.renderTurns();
  chat.bindLiveTurn(chat.conversationKey);
  replaceChatHash(chat.conversationKey);
  chat.renderAttachments();
  chat.updateHeader();
  void chat.syncHandoffBanner();
  chat.renderSessionList?.();
  chat.syncSendButton();
  chat.saveDraft?.();
  void chat.reloadConversation?.({ fresh: true });
}

async function runForkTurn(chat, rawText) {
  const selection = chat.selection;
  const sourceKey = chat.conversationKey;
  const fields = withHandoffConsent(requestFields(selection, chat.catalog), chat.trainingHandoffConsent);
  const previewBody = chat.handoffPreviewBody(fields);
  const attachments = chat.attachments.slice();
  const draft = chat.textarea.value;
  // 押した時点のファイル。preview を待つ間に変わったら送らない。
  const files = fileIds(attachments);
  const { machine } = currentTarget(chat);
  const source = forkSource(chat);

  chat.closeSelectionPopup?.();
  chat.forking = true;
  chat.syncSendButton();
  chat.errorArea.replaceChildren();

  const stillOnSource = () => chat.isAlive() && chat.conversationKey === sourceKey;
  try {
    const preview = await api.handoffPreview(previewBody);
    if (!stillOnSource()) return;
    const blocked = handoffBlockedReason(preview);
    if (blocked !== null) {
      if (chat.selection === selection) chat.blockHandoff(blocked, preview);
      return;
    }

    if (files.length && !(sameSelection(chat.selection, selection)
      && filesUnchanged(attachments, files, chat.attachments, { machine: currentTarget(chat).machine, refusal: currentRefusal(chat) }))) {
      chat.errorArea.replaceChildren(errorLine(SEND_CHANGED_TEXT));
      return;
    }

    const key = newConversationKey();
    chat.unsavedKey = key;
    const content = composeOutgoingContent(rawText, attachments);
    const title = derivePromptTitle(rawText) || key;
    chat.attachments = chat.attachments.filter((item) => !attachments.includes(item));
    if (chat.textarea.value === draft) {
      chat.textarea.value = "";
      chat.fitTextarea?.();
    }
    chat.renderAttachments();
    turnStore.setOpenConversation(key);
    startTurn(key, forkFields(fields, previewBody), content, rawText, attachments, title, files);
    chat.trainingHandoffConsent = false;

    chat.conversationKey = key;
    chat.handoff = null;
    chat.rewindContext = [];
    chat.pendingHandoff = key;
    chat.sourceProvider = null;
    chat.sourceRuntimeSessionId = null;
    chat.sessionLastModel = fields.model;
    chat.lastRunTarget = runTarget(selection);
    savePreferredModel(chat.lastRunTarget.name);
    chat.resetSettingsBaseline(selection);
    chat.sessionTitle = title;
    chat.sessionCustomTitle = null;
    chat.sessionAutoTitle = null;
    chat.turns = [];
    // The fork is a different conversation: the panels (Changes, Agents, the side pane) start over for it.
    chat.resetPanels?.();
    chat.sessionEvents?.setTurns(chat.turns);
    chat.messagesEl.replaceChildren();
    replaceChatHash(key);
    chat.updateHeader();
    chat.bindLiveTurn(key);
    watchSend({
      key, text: rawText, attachments, known: new Set(), selection, machine,
      from: { source: sourceKey, reopen: (target, returned) => returnToSource(target, source, returned) },
    });
    chat.renderSessionList?.();
    chat.scrollToBottom(true);
    void chat.syncHandoffBanner();
    void chat.loadSessions();
  } catch (err) {
    if (stillOnSource()) {
      noteHistoryRefusal(chat, err.message);
      chat.errorArea.replaceChildren(errorLine(err.message));
    }
  } finally {
    chat.forking = false;
    if (chat.isAlive()) {
      chat.syncSendButton();
      chat.textarea.focus();
    }
  }
}

function createTurnView(chat, conversationKey, record) {
  const filePlace = () => chat.placeForTurn?.(record.model) ?? null;
  const segmentView = buildSegmentView({ filePlace, onFileLink: (ref, event) => chat.openFileLink?.(ref, event, filePlace()) });
  const approvalsWrap = el("div", { class: "chat-approvals-wrap" });
  // 区間の下: 動いている間は進み具合の行、終わったら失敗・停止・空応答の注記。
  const tailWrap = el("div", { class: "chat-msg-tail" });
  const metaWrap = el("div", { class: "chat-msg-meta" });
  const target = el("div", { class: "chat-run-target small muted", hidden: true });
  let renderedTarget = null;
  const assistantNode = el("article", { class: "chat-msg chat-msg--assistant" },
    target, segmentView.node, approvalsWrap, tailWrap, metaWrap);
  const cleanPrompt = stripNotices(record.prompt || "");
  const userNode = cleanPrompt || record.attachments?.length
    ? buildUserMessage(userMessageParts(record, cleanPrompt))
    : null;
  const initialNoticeNode = buildHeadDividers(record);
  let renderedNoticeKey = headDividersKey(record) || null;
  let latestAgents = Array.isArray(chat.conversationAgents) ? chat.conversationAgents : null;
  segmentView.syncAgents(latestAgents);

  return {
    record,
    noticeNode: initialNoticeNode,
    userNode,
    assistantNode,
    segmentView,
    approvalsWrap,
    tailWrap,
    metaWrap,
    renderedApprovals: new Map(),
    renderedSegments: 0,
    liveIndicator: null,
    wasLive: isLiveTurnStatus(record.status),
    finalized: false,
    syncAgents(nextAgents) {
      latestAgents = Array.isArray(nextAgents) ? nextAgents : null;
      segmentView.syncAgents(latestAgents);
    },
    sync(nextRecord) {
      const nextNoticeKey = headDividersKey(nextRecord) || null;
      if (nextNoticeKey !== renderedNoticeKey) {
        renderedNoticeKey = nextNoticeKey;
        const nextNode = buildHeadDividers(nextRecord);
        if (this.noticeNode && nextNode) {
          this.noticeNode.replaceWith(nextNode);
          this.noticeNode = nextNode;
        } else if (this.noticeNode && !nextNode) {
          this.noticeNode.remove();
          this.noticeNode = null;
        } else if (!this.noticeNode && nextNode) {
          this.noticeNode = nextNode;
          const anchor = this.userNode || this.assistantNode;
          anchor.before(nextNode);
        }
      }
      const label = runTargetLabel(nextRecord.runTarget, chat.catalog);
      if (label !== renderedTarget) {
        renderedTarget = label;
        target.textContent = label ?? "";
        target.hidden = !label;
      }
      const live = isLiveTurnStatus(nextRecord.status);
      segmentView.sync(nextRecord.segments.items, { live });
      this.renderedSegments = nextRecord.segments.items.length;

      for (const approval of nextRecord.approvals) {
        if (!approval?.request_id) continue;
        const existingCard = this.renderedApprovals.get(approval.request_id);
        if (existingCard) {
          if (approval.decision) existingCard.syncDecision?.(approval.decision, approval.answers);
          continue;
        }
        // Live Console turns are started and restored through the admin-only turn routes.
        const card = buildPendingCard(approval,
          (id, decision, answers) => turnStore.decideApproval(conversationKey, id, decision, answers));
        this.renderedApprovals.set(approval.request_id, card);
        // The card stays where the request arrived; later output goes below it. A request known only from the
        // pending list (no frame seen) goes under the turn.
        (segmentView.approvalSlot(approval.request_id) ?? approvalsWrap).append(card);
      }

      if (live) this.wasLive = true;

      // While the turn runs, a moving line says what it is doing and for how long.
      if (live && !this.finalized) {
        if (!this.liveIndicator) {
          this.liveIndicator = buildLiveIndicator();
          tailWrap.replaceChildren(this.liveIndicator.node);
        }
        this.liveIndicator.sync(nextRecord);
      }

      if (!live && !this.finalized) {
        this.finalized = true;
        this.liveIndicator?.stop();
        this.liveIndicator = null;
        tailWrap.replaceChildren(...buildTurnTail({
          status: nextRecord.status,
          hasText: Boolean(nextRecord.text),
          errorMessage: nextRecord.error,
          backgroundChild: Boolean(nextRecord.backgroundChild),
        }));
        segmentView.finalize(nextRecord.status);
        if (nextRecord.model) chat.sessionLastModel = nextRecord.model;
        const startMs = typeof nextRecord.startedAt === "number" ? nextRecord.startedAt : Date.now();
        const endMs = typeof nextRecord.finishedAt === "number" ? nextRecord.finishedAt : Date.now();
        const elapsed = Math.max(0, endMs - startMs);
        const meta = turnMetaRow({
          model: label ? null : nextRecord.model,
          resolvedModel: label ? null : nextRecord.resolvedModel,
          usage: nextRecord.usage,
          elapsed,
          sessionEvent: nextRecord.sessionEvent,
        });
        metaWrap.replaceChildren(...[meta].filter(Boolean));
        if (!isAlreadyInHistory(chat, nextRecord)) {
          const completedTurn = {
            id: nextRecord.interactionId ?? null,
            _turnRecord: nextRecord,
            prompt: stripNotices(nextRecord.prompt || ""),
            attachments: nextRecord.attachments,
            response: nextRecord.text || "",
            model: nextRecord.model || null,
            metadata: {
              ...(nextRecord.turnOrigin ? { turn_origin: nextRecord.turnOrigin } : {}),
              ...(Array.isArray(nextRecord.wakeNotices) && nextRecord.wakeNotices.length
                ? { wake_notices: nextRecord.wakeNotices }
                : {}),
              ...(Number.isInteger(nextRecord.queued) ? { queued: nextRecord.queued } : {}),
              ...(Array.isArray(nextRecord.attachedFiles) ? { attached_files: nextRecord.attachedFiles } : {}),
            },
            tokens_in: nextRecord.usage?.prompt_tokens ?? null,
            tokens_out: nextRecord.usage?.completion_tokens ?? null,
            usage: nextRecord.usage ?? null,
            context_breakdown: nextRecord.contextBreakdown ?? null,
            started_at: nextRecord.startedAt ?? null,
            first_token_at: nextRecord.firstTokenAt ?? null,
            finished_at: nextRecord.finishedAt ?? null,
            latency_ms: elapsed,
            status: nextRecord.status,
            error_message: nextRecord.error || null,
          };
          chat.turns.push(completedTurn);
          const rewind = rewindButton(chat, completedTurn);
          if (rewind) this.userNode?.append(rewind);
          chat.sessionEvents?.pushTurn(completedTurn);
        }
        if (this.wasLive) void chat.loadSessions();
        // The turn's tools may have renamed the conversation or moved its working folder.
        if (this.wasLive) void chat.syncFromHost?.();
        // The Host names a conversation after its first reply; that name is read back from the detail.
        if (this.wasLive && isFirstTitleTurn(chat.turns, titleTurnOfRecord(nextRecord), chat.sessionCustomTitle, { olderNotLoaded: chat.history?.hasOlder() })) {
          chat.titlePoll?.start();
        }
      }
      chat.scrollToBottom();
    },
  };
}

function isAlreadyInHistory(chat, record) {
  if (!record || isLiveTurnStatus(record.status)) return false;
  return chat.turns.some((turn) => (
    turn._turnRecord === record
    || (record.interactionId != null && turn.id === record.interactionId)
  ));
}

export function mountStream(chat) {
  let unsubscribe = null;
  let boundConversationKey = null;
  let activeView = null;
  let pendingRender = null;
  let lastInsightsRecord = null;
  let lastInsightsVersion = null;

  chat.forking = false;
  chat.isStreaming = () => chat.forking || Boolean(chat.conversationKey && isLiveTurnStatus(turnStore.get(chat.conversationKey)?.status));
  chat.isStopping = () => Boolean(chat.conversationKey && turnStore.get(chat.conversationKey)?.cancelling);
  chat.stopStream = async (origin) => {
    if (!chat.conversationKey || chat.forking) return;
    // The store reports cancellation failures through the conversation subscription.
    await turnStore.stop(chat.conversationKey, origin).catch(() => {});
  };
  chat.syncLiveAgents = (agents) => {
    activeView?.syncAgents?.(agents);
  };

  function maybeRefreshInsights(record, force = false) {
    const version = typeof record?.insightsVersion === "number" ? record.insightsVersion : null;
    if (
      force
      || record !== lastInsightsRecord
      || version === null
      || version !== lastInsightsVersion
    ) {
      lastInsightsRecord = record;
      lastInsightsVersion = version;
      chat.refreshInsights?.();
    }
  }

  let cancelErrorLine = null;

  function cancelRender() {
    if (!pendingRender) return;
    globalThis.cancelAnimationFrame?.(pendingRender.id);
    pendingRender = null;
  }

  function dropView() {
    cancelRender();
    activeView?.liveIndicator?.stop();
    activeView = null;
  }

  // Keep the first token and control events immediate. Subsequent deltas share a paint.
  function onRecord(conversationKey, record, isDelta) {
    if (!isDelta || activeView?.record !== record || activeView.renderedSegments !== record.segments.items.length
      || typeof globalThis.requestAnimationFrame !== "function") {
      renderRecord(conversationKey, record);
      return;
    }
    if (pendingRender) return;
    const render = {};
    pendingRender = render;
    render.id = globalThis.requestAnimationFrame(() => {
      if (pendingRender !== render) return;
      pendingRender = null;
      renderRecord(conversationKey, record);
    });
  }

  function renderCancelError(message) {
    if (message && cancelErrorLine && chat.errorArea.contains(cancelErrorLine) && cancelErrorLine.textContent === message) return;
    cancelErrorLine?.remove();
    cancelErrorLine = message ? errorLine(message) : null;
    if (cancelErrorLine) chat.errorArea.append(cancelErrorLine);
  }

  function renderRecord(conversationKey, record) {
    cancelRender();
    if (!chat.isAlive() || chat.conversationKey !== conversationKey || !record || record._unstreamed) return;
    if (chat.pendingHandoff === conversationKey && (!isLiveTurnStatus(record.status) || (record.turnId && chat.handoff?.kind !== "rewind"))) {
      chat.pendingHandoff = null;
      // Only the handoff record is read, not the turns.
      void api.sessionDetail(conversationKey, { limit: 1 }).then((detail) => {
        if (!chat.isAlive() || chat.conversationKey !== conversationKey) return;
        noteHasFiles(chat, conversationKey, detail.has_files);
        chat.syncSendButton();
        if (detail.handoff) {
          chat.handoff = detail.handoff;
          chat.rewindContext = detail.rewind_context ?? [];
          chat.refreshRewindContext?.();
        }
        chat.insertHandoffDivider?.();
      }).catch(() => {});
    }
    renderCancelError(record.cancelError);
    chat.reconcileLiveTurn?.(record);
    if (isAlreadyInHistory(chat, record)) {
      maybeRefreshInsights(record);
      chat.syncSendButton();
      return;
    }
    let created = false;
    if (!activeView || activeView.record !== record || !chat.messagesEl.contains(activeView.assistantNode)) {
      if (!chat.turns.length && !activeView && chat.handoff?.kind !== "rewind") chat.messagesEl.replaceChildren();
      dropView();
      activeView = createTurnView(chat, conversationKey, record);
      chat.messagesEl.append(...[activeView.noticeNode, activeView.userNode, activeView.assistantNode].filter(Boolean));
      chat.ensureWakeFooter?.();
      chat.insertHandoffDivider?.();
      created = true;
    }
    const wasFinalized = activeView.finalized;
    activeView.sync(record);
    const justFinalized = !wasFinalized && activeView.finalized;
    maybeRefreshInsights(record, created || justFinalized);
    chat.syncSendButton();
  }

  chat.bindLiveTurn = function(conversationKey) {
    const existing = conversationKey ? turnStore.get(conversationKey) : null;
    const sameSubscription = Boolean(unsubscribe && boundConversationKey === conversationKey);
    const keepView = Boolean(
      activeView
      && existing
      && activeView.record === existing
      && chat.messagesEl.contains(activeView.assistantNode),
    );
    if (!sameSubscription && unsubscribe) {
      unsubscribe();
      unsubscribe = null;
      boundConversationKey = null;
    }
    if (!keepView) dropView();
    if (!existing) renderCancelError(null);
    if (!conversationKey) {
      lastInsightsRecord = null;
      lastInsightsVersion = null;
      chat.syncSendButton();
      return;
    }
    if (existing) renderRecord(conversationKey, existing);
    if (!sameSubscription) {
      boundConversationKey = conversationKey;
      unsubscribe = turnStore.subscribe(conversationKey, (record, isDelta) => onRecord(conversationKey, record, isDelta));
    }
  };

  chat.streamCleanup = function() {
    closeImageLightbox();
    renderCancelError(null);
    if (unsubscribe) {
      unsubscribe();
      unsubscribe = null;
      boundConversationKey = null;
    }
    dropView();
    lastInsightsRecord = null;
    lastInsightsVersion = null;
  };

  chat.submitMessage = async function() {
    if (chat.loadingSelection || chat.isStreaming() || chat.forkBlockedReason != null || chat.defaultAliasProblem) return;
    if (isConfirming(chat.conversationKey)) return;
    const rawText = chat.textarea.value.trim();
    if (!rawText && !chat.attachments.length) return;
    if (!chat.requestModel() || validateSelection(chat.selection, chat.catalog).length || chat.filesBlocked?.()) return;
    const wasNewChat = !chat.conversationKey && !chat.rewindDraft;
    const draftSnapshot = wasNewChat ? chat.snapshotDraft?.() : null;
    if (!wasNewChat) chat.clearConversationDraft?.();
    if (chat.shouldForkOnSend()) {
      await runForkTurn(chat, rawText);
      return;
    }
    const currentAttachments = chat.attachments.slice();
    const content = composeOutgoingContent(rawText, currentAttachments);
    const files = fileIds(currentAttachments);
    const { selection } = chat;
    const { machine } = currentTarget(chat);
    const rewind = chat.rewindDraft;
    const known = new Set(chat.turns.map((turn) => turn.id));
    // What this send asks for: a later change of model, place or connection forks from it.
    chat.lastRunTarget = runTarget(chat.selection);
    if (!chat.conversationKey) {
      chat.conversationKey = newConversationKey();
      chat.unsavedKey = chat.conversationKey;
      chat.saveFolderFlags();
      chat.resetSettingsBaseline();
      savePreferredModel(chat.lastRunTarget.name);
      chat.sessionTitle = derivePromptTitle(rawText) || chat.conversationKey;
      replaceChatHash(chat.conversationKey);
    }
    turnStore.setOpenConversation(chat.conversationKey);
    chat.updateHeader();
    if (!chat.turns.length && !chat.rewindDraft) chat.messagesEl.replaceChildren();

    clearComposer(chat);
    chat.setWakeFooter?.(null);
    chat.closeSelectionPopup?.();
    chat.errorArea.replaceChildren();

    // Bind subscription BEFORE turnStore.start() so start() emits directly into one TurnView (no duplicate view).
    chat.bindLiveTurn(chat.conversationKey);

    const fields = rewindFields(requestFields(chat.selection, chat.catalog), rewind);
    if (rewind) {
      chat.pendingHandoff = chat.conversationKey;
      chat.rewindDraft = null;
    }
    startTurn(chat.conversationKey, fields, content, rawText,
      currentAttachments, chat.sessionTitle, files);
    if (rewind || fileItems(currentAttachments).length) {
      // rewind とファイル付きは、戻し先を watchSend が 1 か所だけ決める。新規チャットの下書きはここで手放す。
      if (draftSnapshot) chat.clearDraft();
      const from = rewind
        ? { source: rewind.request.source_session, reopen: (target, returned) => startDraftConversation(target, { ...rewind, ...returned }) }
        : { draftKey: draftSnapshot?.key };
      watchSend({ key: chat.conversationKey, text: rawText, attachments: currentAttachments, known, selection, machine, from });
    } else if (draftSnapshot) {
      // 送信が受理されるまで下書きは消さない。失敗したら戻す。
      watchSentDraft(draftSnapshot, chat.conversationKey);
    }
    chat.renderSessionList?.();
    chat.scrollToBottom(true);
    chat.syncSendButton();
  };
}
