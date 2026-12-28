import { isFresh } from "../start/model.js";
import { stripNotices, wakeStatusDividerModel } from "./agent-notice.js";
import { firstChatIdeas } from "./first-chat.js";
import { rewindButton, rewindContextView } from "./rewind.js";
import { handoffDivider } from "./handoff-divider.js";
import { OLDER_RESULT } from "./history-loader.js";
import { createOlderRow } from "./older-row.js";
import { createRootedObserver } from "./rooted-observer.js";
import { chatHref } from "../executions/routes.js";
import { api } from "../../core/api.js";
import { t } from "../../core/i18n.js";
import { isTouchInput } from "../../core/touch.js";
import { el } from "../../core/dom.js";
import { openingFocus } from "../../core/touch.js";
import { mountHeaderMenu } from "./header-menu.js";
import { confirmDialog } from "../../components/confirm.js";
import { errorLine } from "../../components/states.js";
import { resolveFilePlace } from "./file-panel-model.js";
import { runTargetLabel, executionsHref, handoffBlockedReason, handoffConsentOffered, replaceChatHash } from "./helpers.js";
import { nativeImportBanner, withHandoffConsent } from "./handoff-divider-model.js";
import { bytesLabel } from "../../core/format.js";
import { placeIn, rememberPlace } from "./scroll-memory.js";
import { TURN_EVENTS_STATE } from "./session-events.js";
import { buildWakeStatusDivider, renderHistoricalTurn } from "./timeline.js";
import { isCancelledTurn, partitionHistoryTurns } from "./turn-status.js";
import { turnStore } from "./turn-store.js";
import { loadDefaultAlias } from "./chat-preferences.js";
import { draftKey } from "./draft-store.js";

import {
  chipLabels, chooseAlias, placeChangeKeepsConversation, requestFields, runTarget, runTargetForModel, SELECTION_MODE, unavailableDefaultSelection,
} from "./selection/selection-model.js";
import { discardRewindUploads } from "./file-attachments.js";

// How many older pages are read to find the turn the reader had stopped at.
const RETURN_PAGES = 5;

export function mountConversation(chat) {
  const titleNode = el("h1", { class: "chat-title" }, t("New chat"));
  const parentLink = el("a", { class: "chat-parent-link small", hidden: true });
  chat.titleWrap = el("div", { class: "chat-title-wrap" }, titleNode, parentLink);
  chat.showDelegatedFrom = (parent) => {
    parentLink.hidden = !parent;
    parentLink.textContent = parent ? t`Delegated from ${parent}` : "";
    if (parent) parentLink.setAttribute("href", chatHref(parent));
    else parentLink.removeAttribute("href");
  };
  // Shown by chat-focus.css only on a narrow focus view, where the header names the model instead of the chips.
  chat.headerModel = el("span", { class: "chat-header-model" });
  chat.syncHeaderModel = () => {
    // A gone default alias leaves no model chosen for the owner, whatever the fallback shows underneath.
    chat.headerModel.textContent = chat.defaultAliasProblem ? t("Choose model")
      : chat.selection?.alias || (chat.selection ? chipLabels(chat.selection, chat.catalog).model : "");
  };
  chat.settingsMeta = el("div", { class: "chips chat-header-settings", hidden: true });
  chat.execLink = el("a", { class: "btn btn-sm chat-exec-link", hidden: true, href: "#/executions" }, t("Executions"));
  chat.deleting = false;

  // Fork / Handoff banner: what the next send does to the conversation. The consents live in the strip above the
  // composer (send-notice.js); mountComposer builds chat.sendNotice, so it must run before mountConversation.
  chat.handoffBanner = el("div", { class: "chat-handoff-banner", hidden: true, "aria-live": "polite" });
  const notice = chat.sendNotice;
  chat.forkBlockedReason = null;
  let handoffRevision = 0;

  function effectiveTarget(target) {
    if (target?.mode !== SELECTION_MODE.ALIAS) return target;
    const alias = chooseAlias({}, chat.catalog, target.name);
    return { name: alias.model ?? target.name, place: alias.place ?? target.place ?? null };
  }
  const previousTarget = () => {
    if (chat.lastRunTarget) return effectiveTarget(chat.lastRunTarget);
    const target = runTargetForModel(chat.sessionLastModel, chat.catalog);
    // A reopened conversation's settings keep the connection its last turn asked for.
    if (target?.mode !== SELECTION_MODE.COMPOSE || chat.sessionConnection === undefined) return effectiveTarget(target);
    return { ...target, connection: chat.sessionConnection };
  };
  const selectedTarget = () => effectiveTarget(runTarget(chat.selection));
  /** The place a `file:` link in this chat is read from: the open conversation's, else the one selected for a new chat. */
  chat.currentPlace = () => resolveFilePlace({
    conversationPlace: chat.conversationKey ? previousTarget()?.place : null,
    selectedPlace: selectedTarget()?.place ?? chat.selection?.place ?? null,
  });
  /** The place for a link inside the turn that ran `model`: that turn's own place first, else `currentPlace()`. */
  chat.placeForTurn = (model) => resolveFilePlace({
    turnPlace: runTargetForModel(model, chat.catalog)?.place ?? null,
    conversationPlace: chat.conversationKey ? previousTarget()?.place : null,
    selectedPlace: selectedTarget()?.place ?? chat.selection?.place ?? null,
  });
  // The connection asked for is part of the CLI session's resume key (a session cannot continue under another
  // account), so another one counts like another model. Null is the server's default; undefined is not known
  // (an alias brings its own).
  const connectionChanged = (previous, selected) => previous?.connection !== undefined && selected?.connection !== undefined
    && previous.connection !== selected.connection;
  const targetLabel = (target, withConnection = false) => {
    const label = runTargetLabel({ model_ref: target?.name }, chat.catalog) ?? t("previous model");
    return withConnection ? `${label} · ${target?.connection ?? t("default")}` : label;
  };

  chat.shouldForkOnSend = function() {
    if (!chat.conversationKey || !chat.turns.length) return false;
    if (chat.conversationKey.startsWith("import:")) return true;
    const previous = previousTarget();
    const selected = selectedTarget();
    // A folderless API model on the Host keeps its conversation across a place change: its history is rebuilt from every turn.
    const placeChanged = previous?.place !== selected.place && !placeChangeKeepsConversation(previous, chat.selection, chat.catalog);
    return Boolean(previous && chat.requestModel()
      && (previous.name !== selected.name || placeChanged || connectionChanged(previous, selected)));
  };

  // The user's one-time consent to hand the conversation to a model that may train on it. It belongs to the run
  // target it was given for, and a send clears it.
  chat.trainingHandoffConsent = false;
  let consentTarget = null;
  const targetKey = () => JSON.stringify(selectedTarget());
  const offerConsent = (preview) => {
    if (!handoffConsentOffered(preview, chat.trainingHandoffConsent)) return notice.setHandoff(null);
    notice.setHandoff({
      checked: chat.trainingHandoffConsent,
      turns: preview?.handoff_turns_included ?? preview?.handoff_turns_total,
      onChange: (checked) => {
        chat.trainingHandoffConsent = checked;
        consentTarget = targetKey();
        void chat.syncHandoffBanner();
      },
    });
  };

  chat.handoffPreviewBody = (fields = withHandoffConsent(requestFields(chat.selection, chat.catalog), chat.trainingHandoffConsent)) => ({
    source_conversation_key: chat.conversationKey,
    source_provider: chat.sourceProvider,
    source_runtime_session_id: chat.sourceRuntimeSessionId,
    ...fields,
  });

  chat.blockHandoff = (reason, preview) => {
    handoffRevision += 1;
    chat.forkBlockedReason = reason;
    chat.handoffBanner.replaceChildren(errorLine(reason));
    offerConsent(preview);
    chat.syncSendButton();
  };

  chat.syncHandoffBanner = async function() {
    const rev = ++handoffRevision;
    chat.forkBlockedReason = null;
    if (!chat.shouldForkOnSend() || (chat.trainingHandoffConsent && targetKey() !== consentTarget)) {
      chat.trainingHandoffConsent = false;
    }
    if (!chat.shouldForkOnSend()) {
      chat.handoffBanner.hidden = true;
      chat.handoffBanner.replaceChildren();
      notice.setHandoff(null);
      chat.syncSendButton();
      return;
    }
    const isImport = chat.conversationKey.startsWith("import:");
    const [previous, selected] = [previousTarget(), selectedTarget()];
    const byConnection = connectionChanged(previous, selected);
    const summary = isImport
      ? t`Imported conversation — sending will fork context onto ${targetLabel(selected)}.`
      : t`Run target changed (${targetLabel(previous, byConnection)} → ${targetLabel(selected, byConnection)}) — sending will fork context into a new conversation.`;
    const detail = el("span", { class: "small muted mono" }, t("Checking handoff…"));
    const summaryNode = el("span", { class: "small" }, summary);
    chat.handoffBanner.replaceChildren(summaryNode, detail);
    chat.handoffBanner.hidden = false;
    // A consent already given stays put while the preview runs; one not given waits for the preview to offer it.
    offerConsent(chat.trainingHandoffConsent ? {} : null);
    chat.scrollToBottomIfPinned?.();
    if (typeof api.handoffPreview !== "function") return;
    try {
      const preview = await api.handoffPreview(chat.handoffPreviewBody());
      if (!chat.isAlive() || rev !== handoffRevision) return;
      const blocked = handoffBlockedReason(preview);
      if (blocked !== null) {
        chat.forkBlockedReason = blocked;
        detail.replaceChildren(errorLine(blocked));
      } else if (nativeImportBanner(preview)) {
        const native = nativeImportBanner(preview);
        summaryNode.textContent = native.summary;
        detail.textContent = native.detail;
      } else {
        detail.textContent = t`${preview.handoff_turns_included}/${preview.handoff_turns_total} turns · ${bytesLabel(preview.preview_bytes)}${preview.handoff_truncated ? t(" · truncated") : ""}${preview.file_planned ? t(" · transcript file planned") : ""}`;
      }
      offerConsent(preview);
      chat.syncSendButton();
    } catch {
      if (chat.isAlive() && rev === handoffRevision) {
        detail.textContent = "";
        offerConsent(null);
      }
    }
  };

  async function deleteConversation() {
    const key = chat.conversationKey;
    if (!key || chat.deleting) return;
    const confirmed = await confirmDialog({ title: t("Delete this conversation?"), confirmLabel: t("Confirm delete") });
    if (!confirmed || !chat.isAlive() || chat.conversationKey !== key) return;
    chat.deleting = true;
    headerMenu.setBusy(true);
    chat.syncSendButton();
    chat.errorArea.replaceChildren();
    try {
      await api.deleteSession(key);
      turnStore.forget(key);
      if (chat.isAlive()) void chat.loadSessions();
      if (!chat.isAlive() || chat.conversationKey !== key) return;
      chat.deleting = false;
      replaceChatHash();
      chat.resetToNewChat();
    } catch (err) {
      if (chat.isAlive()) chat.errorArea.replaceChildren(errorLine(err.message));
    } finally {
      chat.deleting = false;
      headerMenu.setBusy(false);
      if (chat.isAlive()) chat.syncSendButton();
    }
  }

  chat.renameConversation = renameConversation;
  chat.deleteConversation = deleteConversation;
  const headerMenu = mountHeaderMenu({
    onRename: renameConversation, onDelete: deleteConversation, extraItems: () => chat.menuExtras?.() ?? [],
    hasConversation: () => Boolean(chat.conversationKey),
  });
  chat.headerMenu = headerMenu.node;
  chat.headerMenuControl = headerMenu;
  chat.registerMoveToProject = (handler) => headerMenu.registerMoveHandler(
    handler && (() => handler(chat.conversationKey)),
  );

  // The focus view names a conversation the way the history list does (an automated run shows its label, not raw JSON).
  chat.syncTitle = function() {
    const named = chat.conversationKey && chat.isFocus?.() ? chat.focusTitle?.() : null;
    const title = named || chat.sessionTitle;
    titleNode.textContent = title || (chat.conversationKey ? chat.conversationKey : t("New chat"));
    titleNode.className = title || !chat.conversationKey ? "chat-title" : "chat-title mono";
  };

  chat.updateHeader = function() {
    chat.syncTitle();
    // Without a conversation the menu is only for the phone's extra items; chat.css hides it on wide screens.
    if (chat.conversationKey) chat.headerMenu.removeAttribute("data-bare");
    else chat.headerMenu.setAttribute("data-bare", "");
    headerMenu.close();
    chat.execLink.hidden = !chat.conversationKey;
    if (chat.conversationKey) {
      chat.execLink.setAttribute("href", executionsHref(chat.conversationKey, chat.sourceProvider, chat.sourceRuntimeSessionId));
    }
    chat.syncHeaderModel();
    chat.syncStageMode?.();
    const settingChips = [];
    const cwd = chat.selection.folder;
    if (chat.conversationKey && cwd) {
      settingChips.push(el("span", { class: "chip chat-cwd-chip", title: cwd }, `cwd: ${cwd}`));
    }
    if (chat.conversationKey && chat.selection.effort) {
      settingChips.push(el("span", { class: "chip" }, `effort: ${chat.selection.effort}`));
    }
    chat.settingsMeta.replaceChildren(...settingChips);
    chat.settingsMeta.hidden = settingChips.length === 0;
  };

  function renameConversation() {
    if (!chat.conversationKey) return;
    const input = el("input", {
      type: "text", class: "input", maxlength: 160, "aria-label": t("Chat title"),
      value: chat.sessionCustomTitle || chat.sessionTitle || "",
    });
    const save = el("button", { type: "submit", class: "btn btn-sm btn-primary" }, t("Save"));
    const cancel = el("button", { type: "button", class: "btn btn-sm" }, t("Cancel"));
    const form = el("form", { class: "chat-rename-form", "data-editing": true }, input, save, cancel);
    const restore = () => { chat.titleWrap.replaceChildren(titleNode, parentLink); };
    cancel.addEventListener("click", restore);
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      save.disabled = cancel.disabled = input.disabled = true;
      try {
        const nextTitle = input.value.trim() || null;
        const saved = await api.setSessionTitle(chat.conversationKey, nextTitle);
        if (!chat.isAlive()) return;
        chat.sessionCustomTitle = saved.title;
        // Clearing the manual title falls back to the automatic one, not to the raw conversation key.
        chat.sessionTitle = saved.title || chat.sessionAutoTitle || chat.conversationKey;
        chat.updateHeader();
        restore();
        void chat.loadSessions();
      } catch (err) {
        if (chat.isAlive()) chat.errorArea.replaceChildren(errorLine(err.message));
        save.disabled = cancel.disabled = input.disabled = false;
      }
    });
    chat.titleWrap.replaceChildren(form, parentLink);
    input.focus();
  }

  // Messages area
  chat.errorArea = el("div", { class: "chat-error-area" });
  chat.messagesEl = el("div", { class: "chat-messages", role: "log", "aria-live": "off" });

  let pinnedToBottom = true;
  let pendingScrollRaf = null;
  let resizeObserver = null;
  let returningTo = null; // the remembered place this view is going back to, until it is reached or the reader moves

  function maxScrollTop() {
    if (typeof chat.messagesEl.scrollHeight !== "number") return 0;
    const clientHeight = typeof chat.messagesEl.clientHeight === "number" ? chat.messagesEl.clientHeight : 0;
    return Math.max(0, chat.messagesEl.scrollHeight - clientHeight);
  }

  // 一覧自体がスクロールしない (スマホ等でページがスクローラ) 場合はページ側の位置で判定する。
  function isPageNearBottom() {
    const page = globalThis.document?.scrollingElement;
    if (!page || typeof page.scrollHeight !== "number") return true;
    const viewport = typeof page.clientHeight === "number" ? page.clientHeight : 0;
    return page.scrollHeight - viewport - (page.scrollTop || 0) < 96;
  }

  function isNearBottom() {
    if (typeof chat.messagesEl.scrollHeight !== "number") return true;
    if (maxScrollTop() === 0) return isPageNearBottom();
    return maxScrollTop() - (chat.messagesEl.scrollTop || 0) < 96;
  }

  function applyScrollToBottom() {
    const max = maxScrollTop();
    chat.messagesEl.scrollTop = max;
    if (max === 0) {
      const lastMessage = chat.messagesEl.lastElementChild;
      if (lastMessage?.scrollIntoView) {
        lastMessage.style.scrollMarginBottom = `${chat.composerForm?.offsetHeight || 0}px`;
        lastMessage.scrollIntoView({ block: "end" });
      }
    }
  }

  function cancelPendingScroll() {
    if (pendingScrollRaf !== null && typeof globalThis.cancelAnimationFrame === "function") {
      globalThis.cancelAnimationFrame(pendingScrollRaf);
    }
    pendingScrollRaf = null;
  }

  // レイアウト確定やコンポーザ高さ変化の後にも最新メッセージが隠れないよう rAF で追従する。
  function scheduleScrollToBottom() {
    applyScrollToBottom();
    cancelPendingScroll();
    if (typeof globalThis.requestAnimationFrame === "function") {
      pendingScrollRaf = globalThis.requestAnimationFrame(() => {
        pendingScrollRaf = null;
        if (chat.isAlive() && pinnedToBottom) applyScrollToBottom();
      });
    }
  }

  chat.messagesEl.addEventListener("wheel", cancelPendingScroll);
  chat.messagesEl.addEventListener("touchstart", cancelPendingScroll);
  chat.messagesEl.addEventListener("pointerdown", cancelPendingScroll);
  // The reader took over: no more going back to where they were last time.
  for (const type of ["wheel", "touchstart", "pointerdown", "keydown"]) {
    chat.messagesEl.addEventListener(type, () => { returningTo = null; });
  }
  function syncPinnedFromScroll() {
    if (pendingScrollRaf !== null) return;
    pinnedToBottom = isNearBottom();
  }
  chat.messagesEl.addEventListener("scroll", syncPinnedFromScroll);
  // An image in a reply gets its height only once it has loaded (`load` does not bubble, so listen on the way down).
  chat.messagesEl.addEventListener("load", () => chat.scrollToBottomIfPinned(), true);
  // ページがスクローラのときは window の scroll が唯一の手がかり。
  const onPageScroll = () => {
    if (maxScrollTop() === 0) syncPinnedFromScroll();
  };
  globalThis.addEventListener?.("scroll", onPageScroll, { passive: true });

  if (typeof globalThis.ResizeObserver === "function") {
    resizeObserver = new globalThis.ResizeObserver(() => {
      if (chat.isAlive() && pinnedToBottom) applyScrollToBottom();
    });
    resizeObserver.observe(chat.messagesEl);
    if (chat.composerForm) resizeObserver.observe(chat.composerForm);
  }

  chat.scrollToBottomIfPinned = function() {
    if (pinnedToBottom) scheduleScrollToBottom();
  };

  chat.scrollToBottom = function(force = false) {
    if (force) {
      returningTo = null;
      pinnedToBottom = true;
      scheduleScrollToBottom();
      return;
    }
    if (pinnedToBottom || isNearBottom()) {
      pinnedToBottom = true;
      applyScrollToBottom();
    }
  };

  chat.conversationCleanup = function() {
    headerMenu.close();
    cancelPendingScroll();
    globalThis.removeEventListener?.("scroll", onPageScroll);
    globalThis.removeEventListener?.("resize", onWindowResize);
    resizeObserver?.disconnect();
    resizeObserver = null;
    olderRow.dispose();
    bubbleObserver.disconnect();
  };

  // The selection a new chat opens with. A project's own settings win; otherwise the saved default alias. If that
  // alias has gone, nothing is chosen for the owner: no other alias, no Full approval, no leftover folder. Send stays
  // blocked (chat.defaultAliasProblem) until a picker or Preferences changes the selection.
  const missingAliasMessage = (name) => t`Default alias "${name}" is not available. Choose a model or update Preferences.`;
  chat.newChatSelection = function(settings) {
    chat.defaultAliasProblem = null;
    chat.newChatBaseline = null;
    const name = settings ? null : loadDefaultAlias();
    let selection;
    if (!name) selection = chat.initialSelection(settings, undefined, { fresh: true });
    else if (chat.catalog.aliases?.some((alias) => alias.name === name)) selection = chat.initialSelection({ alias: name });
    else {
      chat.defaultAliasProblem = missingAliasMessage(name);
      selection = unavailableDefaultSelection(chat.initialSelection(), chat.catalog);
    }
    if (!settings) chat.newChatBaseline = selection;
    chat.draftBaseline = selection;
    return selection;
  };

  // Preferences saved: the problem is the owner's to have resolved. An untouched new chat picks up the new default.
  chat.refreshWelcome = () => {
    if (!chat.conversationKey && !chat.rewindDraft && !chat.turns.length) chat.renderWelcome();
  };
  chat.refreshNewChatSelection = function() {
    // The block ends only when the saved default is now None or a usable alias; a name that is still missing keeps it.
    const name = loadDefaultAlias();
    const stillMissing = Boolean(name) && !chat.catalog.aliases?.some((alias) => alias.name === name);
    chat.defaultAliasProblem = chat.defaultAliasProblem && stillMissing ? missingAliasMessage(name) : null;
    const untouched = !chat.conversationKey && !chat.rewindDraft && chat.newChatBaseline
      && chat.selection === chat.newChatBaseline && !chat.textarea.value && !chat.attachments.length
      && !chat.isStreaming?.();
    if (!untouched) {
      chat.syncSelectionRow();
      chat.updateHeader();
      chat.refreshWelcome();
      chat.syncSendButton();
      return;
    }
    chat.selection = chat.newChatSelection();
    chat.resetSettingsBaseline();
    chat.syncSelectionRow();
    chat.updateHeader();
    chat.renderAttachments();
    chat.renderWelcome();
    void chat.syncHandoffBanner();
    chat.syncSendButton();
  };

  chat.onSessionsRendered = () => {
    chat.syncTitle();
    // The list arrives after the page: the first chat ever gets something to start from.
    const first = chat.hasNoConversations?.() === true && !isFresh(chat.config);
    if (first === (chat.firstChat ?? false)) return;
    chat.firstChat = first;
    chat.refreshWelcome();
  };

  chat.renderWelcome = function() {
    // A gone default is fixed in Preferences; with no default saved, the same dialog offers one.
    const prefsLabel = !chat.openPreferences ? null : chat.defaultAliasProblem ? t("Update Preferences")
      : !loadDefaultAlias() && chat.catalog.aliases?.length ? t("Choose a default alias") : null;
    chat.messagesEl.replaceChildren(el("div", { class: "chat-empty" },
      el("h2", { class: "chat-empty-title" }, t("Start a conversation")),
      isFresh(chat.config) && el("a", { class: "chat-empty-link", href: "#/start" }, t("Set up Kotoyose first")),
      prefsLabel && el("button", {
        type: "button", class: "chat-empty-link", onclick: (event) => chat.openPreferences(event?.currentTarget),
      }, prefsLabel),
      chat.firstChat && firstChatIdeas((text) => {
        chat.textarea.value = text;
        chat.fitTextarea?.();
        chat.syncSendButton();
        chat.textarea.focus();
      })));
    chat.refreshInsights?.();
  };

  const historicalViewsById = new Map();
  const historicalEntries = [];
  chat.conversationAgents = [];

  // The "Load older turns" row sits above the first loaded turn while older ones exist (chat.history knows).
  // The list is the scroller when it scrolls; otherwise (a phone) the page is, and the viewport is the root.
  const scrollRoot = () => (maxScrollTop() > 0 ? chat.messagesEl : null);
  const olderRow = createOlderRow({ onLoad: () => void chat.history?.loadOlder(), getRoot: scrollRoot });

  // Turns that came in without their events (on a phone, or read for Rewind or Fork): each bubble reads its own turn's events
  // when it comes near the screen, and the bubble is filled in then (see hydrateHistoricalTurns).
  const bubbleTurnIds = new Map();
  const bubbleObserver = createRootedObserver({
    getRoot: scrollRoot,
    rootMargin: "600px 0px 600px 0px",
    onIntersect(node) {
      const turnId = bubbleTurnIds.get(node);
      bubbleObserver.unobserve(node);
      bubbleTurnIds.delete(node);
      if (turnId != null && chat.sessionEvents?.getTurnEventsState(turnId).status !== TURN_EVENTS_STATE.LOADED) {
        void chat.sessionEvents.loadTurnEvents(turnId);
      }
    },
  });
  function observeBubbles(entries) {
    for (const { turn, assistantNode } of entries) {
      if (turn.id == null || !assistantNode?.hydrateEvents || assistantNode.isHydrated?.()) continue;
      bubbleTurnIds.set(assistantNode, turn.id);
      bubbleObserver.observe(assistantNode);
    }
  }
  // The window changed size: the scroller (list or page) may be the other one now.
  const onWindowResize = () => {
    olderRow.reselect();
    bubbleObserver.reselect();
  };
  globalThis.addEventListener?.("resize", onWindowResize);
  chat.syncOlderRow = () => {
    const info = chat.history?.info();
    if (!info?.hasOlder) {
      olderRow.unwatch();
      olderRow.node.remove();
      return;
    }
    olderRow.sync(info);
    const anchor = historicalEntries[0]?.nodes[0];
    if (anchor && chat.messagesEl.contains(anchor)) {
      if (anchor.previousElementSibling !== olderRow.node) anchor.before(olderRow.node);
    } else if (!chat.messagesEl.contains(olderRow.node)) {
      chat.messagesEl.append(olderRow.node);
    }
    // A row that stays in view after a read must be looked at again: an observer reports only changes.
    if (info.status === "idle") olderRow.watch();
  };

  let wakeFooterNode = null;
  let wakeFooterSignature = null;

  chat.ensureWakeFooter = () => {
    if (!wakeFooterNode || !chat.conversationKey) return;
    if (chat.messagesEl.querySelector(".chat-empty")) return;
    chat.messagesEl.append(wakeFooterNode);
  };

  // While the wake footer shows the same fact, the last turn's "Auto-wake paused …" line stays hidden (no duplicate).
  // Once the footer goes (for example after a send), the line returns as the turn's record.
  const syncWakeLimitLine = () => {
    const last = historicalEntries.at(-1);
    if (last?.limitNode) last.limitNode.hidden = Boolean(wakeFooterNode);
  };

  chat.setWakeFooter = (detail) => {
    const model = detail ? wakeStatusDividerModel(detail) : null;
    if (!model) {
      wakeFooterNode?.remove();
      wakeFooterNode = null;
      wakeFooterSignature = null;
      syncWakeLimitLine();
      return;
    }
    const sig = `${model.isError ? "err" : "paused"}:${model.text}`;
    if (sig !== wakeFooterSignature) {
      const next = buildWakeStatusDivider(model);
      if (wakeFooterNode && chat.messagesEl.contains(wakeFooterNode)) {
        wakeFooterNode.replaceWith(next);
      }
      wakeFooterNode = next;
      wakeFooterSignature = sig;
    }
    chat.ensureWakeFooter();
    syncWakeLimitLine();
  };

  chat.updateConversationAgents = (detail) => {
    chat.conversationAgents = Array.isArray(detail?.agents) ? detail.agents : [];
    for (const entry of historicalEntries) {
      entry.assistantNode?.syncAgents?.(chat.conversationAgents);
    }
    chat.syncLiveAgents?.(chat.conversationAgents);
    chat.setWakeFooter(detail);
  };

  // 遅延同期や turn_started 到着でライブレコードが既存の履歴ターンを引き継いだ場合、
  // 重複する履歴バブルとターンエントリを除去する。
  chat.reconcileLiveTurn = function(record) {
    if (!record || !chat.turns.length) return false;
    const { historicalTurns, ownedTurns } = partitionHistoryTurns(chat.turns, record);
    if (!ownedTurns.length) return false;
    const ownedSet = new Set(ownedTurns);
    const ownedPrompt = ownedTurns.map((t) => stripNotices(t.prompt)).find(Boolean);
    if (ownedPrompt && chat.conversationKey) {
      turnStore.hydratePrompt(chat.conversationKey, ownedPrompt);
    }
    const firstOwned = ownedTurns[0];
    if (firstOwned?.metadata?.turn_origin && !record.turnOrigin) {
      record.turnOrigin = firstOwned.metadata.turn_origin;
    }
    if (Array.isArray(firstOwned?.metadata?.wake_notices) && !record.wakeNotices) {
      record.wakeNotices = firstOwned.metadata.wake_notices;
    }
    if (Number.isInteger(firstOwned?.metadata?.queued) && !record.queued) {
      record.queued = firstOwned.metadata.queued;
    }
    chat.turns = historicalTurns;
    for (let i = historicalEntries.length - 1; i >= 0; i -= 1) {
      const entry = historicalEntries[i];
      if (!ownedSet.has(entry.turn)) continue;
      for (const node of entry.nodes) node.remove();
      if (entry.turn.id != null) historicalViewsById.delete(entry.turn.id);
      historicalEntries.splice(i, 1);
    }
    chat.sessionEvents?.setTurns(chat.turns);
    return true;
  };

  // How far a node's top is above the top edge of what is on show (negative: it starts above, so its growth pushes the
  // reader down), and its height. Null where the DOM cannot measure.
  function measure(node) {
    if (typeof node.getBoundingClientRect !== "function") return null;
    const rect = node.getBoundingClientRect();
    const edge = maxScrollTop() > 0 ? chat.messagesEl.getBoundingClientRect().top : 0;
    return { above: rect.top - edge < 0, height: rect.height };
  }

  // What scrolls: the list, or (when the list does not scroll, a phone) the page.
  const scroller = () => (maxScrollTop() > 0 ? chat.messagesEl : (globalThis.document?.scrollingElement ?? chat.messagesEl));

  // The events of a long conversation come in one turn at a time. Filling in each at once would lay the whole
  // conversation out again for each, so those of one frame go in together. (No frames run in a hidden tab.)
  let pendingHydration = false;
  chat.scheduleHydration = function() {
    if (typeof globalThis.requestAnimationFrame !== "function" || globalThis.document?.hidden) {
      chat.hydrateHistoricalTurns();
      return;
    }
    if (pendingHydration) return;
    pendingHydration = true;
    globalThis.requestAnimationFrame(() => {
      pendingHydration = false;
      if (chat.isAlive()) chat.hydrateHistoricalTurns();
    });
  };

  chat.hydrateHistoricalTurns = function() {
    if (!chat.sessionEvents) return;
    // DOM 高さが伸びる前に末尾追従状態を確認する。
    const shouldKeepBottom = pinnedToBottom || isNearBottom();
    const box = scroller();
    const topBefore = box.scrollTop;
    let growth = 0;
    let hydratedAny = false;
    for (const [turnId, node] of historicalViewsById) {
      const state = chat.sessionEvents.getTurnEventsState(turnId);
      if (state.status === TURN_EVENTS_STATE.LOADED && Array.isArray(state.items)) {
        // Only a bubble not filled in yet can still grow; one that starts above the reader grows downward into them.
        const before = shouldKeepBottom || node.isHydrated?.() ? null : measure(node);
        if (node.hydrateEvents?.(state.items)) {
          hydratedAny = true;
          if (before?.above) growth += measure(node).height - before.height;
        }
        const turn = chat.turns.find((t) => t.id === turnId);
        if (turn && isCancelledTurn(turn, state.items) && chat.conversationKey) {
          turnStore.reconcileStopped(chat.conversationKey, turnId);
        }
      }
    }
    if (returningTo && applyPlace()) return;
    // An absolute position (where it was plus what grew), so a browser that anchors the scroll by itself adds no shift.
    if (growth) box.scrollTop = topBefore + growth;
    if (hydratedAny && shouldKeepBottom) {
      pinnedToBottom = true;
      scheduleScrollToBottom();
    }
  };

  const viewTop = () => (maxScrollTop() > 0 ? chat.messagesEl.getBoundingClientRect?.().top ?? 0 : 0);
  const entryTop = (entry) => entry.nodes[0]?.getBoundingClientRect?.().top;

  /** Keep the reader's place for the next time this conversation is opened (nothing to keep at the newest message). */
  chat.rememberScroll = function() {
    // Still loading, or another tab (Trajectory) is on show: nothing here can be measured, so the last place stays.
    if (!chat.conversationKey || !historicalEntries.length || !chat.messagesEl.clientHeight) return;
    // Left before the older page with the remembered turn came in: that place still stands.
    if (returningTo && !historicalEntries.some((item) => item.turn.id === returningTo.turnId)) return;
    if (pinnedToBottom || isNearBottom()) {
      rememberPlace(chat.conversationKey, null);
      return;
    }
    const top = viewTop();
    const measured = historicalEntries.filter((entry) => entry.turn.id != null && entryTop(entry) !== undefined);
    const entry = measured.findLast((item) => entryTop(item) <= top) ?? measured[0];
    if (entry) rememberPlace(chat.conversationKey, { turnId: entry.turn.id, offset: entryTop(entry) - top });
  };

  function applyPlace() {
    const entry = returningTo && historicalEntries.find((item) => item.turn.id === returningTo.turnId);
    if (!entry || entryTop(entry) === undefined) return false;
    cancelPendingScroll();
    pinnedToBottom = false;
    scroller().scrollTop += entryTop(entry) - viewTop() - returningTo.offset;
    return true;
  }

  /**
   * Back to the remembered place, if there is one. Its turn may be in an older page: a few pages are read to reach it.
   * The place holds while the steps of the turns come in (see hydrateHistoricalTurns), until the reader moves.
   */
  chat.restoreScroll = async function() {
    const place = chat.conversationKey ? placeIn(chat.conversationKey) : null;
    returningTo = place;
    for (let page = 0; place && returningTo === place && !applyPlace(); page += 1) {
      if (page >= RETURN_PAGES || !chat.history?.info().hasOlder
        || await chat.history.loadOlder() !== OLDER_RESULT.LOADED) {
        if (returningTo === place) returningTo = null;
        return;
      }
    }
  };

  let dividerRecord = null;
  let dividerNode = null;
  chat.insertHandoffDivider = () => {
    if (!chat.handoff) return;
    if (dividerRecord !== chat.handoff) {
      dividerNode?.remove();
      const key = chat.conversationKey;
      dividerRecord = chat.handoff;
      dividerNode = handoffDivider(chat.handoff, async () => (await api.handoffTail(key)).tail);
    }
    if (!chat.messagesEl.contains(dividerNode)) {
      const context = chat.messagesEl.querySelector(".chat-rewind-context");
      if (context) context.after(dividerNode);
      else chat.messagesEl.prepend(dividerNode);
    }
  };

  chat.refreshRewindContext = () => {
    const current = chat.messagesEl.querySelector(".chat-rewind-context");
    current?.remove();
    if (chat.handoff?.kind === "rewind") {
      const context = rewindContextView(chat.rewindContext);
      if (context) chat.messagesEl.prepend(context);
    }
  };

  // One loaded turn as its nodes (message, assistant bubble, rewind action, limit line) and its entry for later updates.
  function renderEntry(turn) {
    const loadEvents = chat.sessionEvents
      ? (turnId) => chat.sessionEvents.loadTurnEvents(turnId)
      : null;
    const cachedState = turn.id != null && chat.sessionEvents
      ? chat.sessionEvents.getTurnEventsState(turn.id)
      : null;
    const initialEvents = cachedState?.status === TURN_EVENTS_STATE.LOADED ? cachedState.items : null;
    if (isCancelledTurn(turn, initialEvents) && chat.conversationKey) {
      turnStore.reconcileStopped(chat.conversationKey, turn.id);
    }
    const rendered = renderHistoricalTurn(turn, {
      initialEvents,
      loadEvents,
      catalog: chat.catalog,
      agents: chat.conversationAgents,
      onFileLink: (ref, event) => chat.openFileLink?.(ref, event, chat.placeForTurn?.(turn.model)),
      filePlace: () => chat.placeForTurn?.(turn.model) ?? null,
    });
    const action = rewindButton(chat, turn);
    const userNode = rendered.find((node) => node.className?.includes("chat-msg--user"));
    if (action) userNode?.append(action);
    // The limit line, when present, comes after the assistant bubble, so find the bubble itself.
    const assistantNode = rendered.find((node) => node.classList?.contains("chat-msg--assistant"));
    const limitNode = rendered.find((node) => node.wakeLimitLine === true) ?? null;
    if (turn.id != null && assistantNode?.hydrateEvents) {
      historicalViewsById.set(turn.id, assistantNode);
    }
    return { turn, nodes: rendered, assistantNode, limitNode };
  }

  /**
   * Older turns (just read) go in front of the loaded ones. The scroll position is kept: what the reader looks at
   * stays where it is, however much was added above it.
   */
  chat.prependHistoricalTurns = function(olderTurns) {
    const box = chat.messagesEl;
    // Where the scrolling happens is known before the turns go in: in the list, or (a phone) in the page.
    const page = maxScrollTop() === 0 ? globalThis.document?.scrollingElement : null;
    const heightBefore = box.scrollHeight;
    const topBefore = box.scrollTop;
    const pageHeightBefore = page?.scrollHeight;
    const pageTopBefore = page?.scrollTop;
    const entries = olderTurns.map(renderEntry);
    const nodes = entries.flatMap((entry) => entry.nodes);
    const anchor = historicalEntries[0]?.nodes[0];
    if (nodes.length && anchor && box.contains(anchor)) anchor.before(...nodes);
    else if (nodes.length) box.append(...nodes);
    historicalEntries.unshift(...entries);
    chat.syncOlderRow();
    // Read the new height only now, after the layout; then set the position (an absolute one, so a browser that
    // anchors the scroll by itself does not add its own shift on top).
    box.scrollTop = topBefore + (box.scrollHeight - heightBefore);
    if (page) page.scrollTop = pageTopBefore + (page.scrollHeight - pageHeightBefore);
    observeBubbles(entries);
  };

  chat.renderTurns = function() {
    bubbleObserver.disconnect();
    bubbleTurnIds.clear();
    historicalViewsById.clear();
    historicalEntries.length = 0;
    if (!chat.turns.length && chat.handoff?.kind !== "rewind") {
      const active = chat.conversationKey ? turnStore.get(chat.conversationKey) : null;
      if (active) {
        chat.messagesEl.replaceChildren();
        chat.refreshInsights?.();
        return;
      }
      chat.renderWelcome();
      return;
    }
    const entries = chat.turns.map(renderEntry);
    const nodes = entries.flatMap((entry) => entry.nodes);
    historicalEntries.push(...entries);
    pinnedToBottom = true;
    const context = chat.handoff?.kind === "rewind" ? rewindContextView(chat.rewindContext) : null;
    chat.messagesEl.replaceChildren(...(context ? [context] : []), ...nodes);
    chat.insertHandoffDivider();
    chat.syncOlderRow();
    chat.ensureWakeFooter();
    syncWakeLimitLine();
    scheduleScrollToBottom();
    if (isTouchInput()) observeBubbles(entries);
    chat.refreshInsights?.();
  };

  chat.resetToNewChat = function(settings) {
    // 今の新規チャットの下書きを残してから、行き先の鍵へ切り替える。
    chat.saveDraft?.();
    chat.rememberScroll();
    discardRewindUploads(chat);
    chat.conversationKey = null;
    chat.handoff = null;
    chat.rewindContext = [];
    chat.rewindDraft = null;
    chat.pendingHandoff = null;
    dividerRecord = null;
    dividerNode = null;
    chat.sourceProvider = null;
    chat.sourceRuntimeSessionId = null;
    chat.showDelegatedFrom(null);
    chat.sessionTitle = null;
    chat.sessionCustomTitle = null;
    chat.sessionAutoTitle = null;
    chat.sessionLastModel = null;
    chat.sessionConnection = undefined;
    chat.lastRunTarget = null;
    chat.conversationAgents = [];
    chat.setWakeFooter(null);
    chat.turns = [];
    chat.attachments = [];
    chat.selection = chat.newChatSelection(settings);
    // 前の画面の文字を持ち越さない (会話の文字は、その会話の下書きに残っている)。
    chat.textarea.value = "";
    chat.restoreDraft?.(draftKey(settings?.project));
    chat.fitTextarea?.();
    chat.resetSettingsBaseline();
    turnStore.setOpenConversation(null);
    chat.bindLiveTurn?.(null);
    chat.resetPanels?.();
    chat.errorArea.replaceChildren();
    chat.renderAttachments();
    chat.syncSelectionRow();
    chat.updateHeader();
    chat.renderWelcome();
    void chat.syncHandoffBanner();
    chat.renderSessionList();
    chat.syncSendButton();
    // On touch the new chat opens without the keyboard.
    openingFocus(chat.textarea)?.focus();
  };

}
