import { confirmDialog } from "../../components/confirm.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { openingFocus } from "../../core/touch.js";
import { errorLine } from "../../components/states.js";
import { turnStore } from "./turn-store.js";
import { replaceChatHash } from "./helpers.js";
import { canRewind, forkBlocker, forkDraft, rewindDraft, REWIND_CONFIRM_FILES, REWIND_CONFIRM_FORK, REWIND_CONFIRM_TITLE, REWIND_LABEL } from "./rewind-model.js";
import { renderHistoricalTurn } from "./timeline.js";
import { verifyUpload } from "./file-uploads.js";

function rewindConfirmOptions(attachmentsMissing) {
  const message = [
    REWIND_CONFIRM_FORK,
    el("span", { class: "confirm-dialog-note" }, REWIND_CONFIRM_FILES),
    attachmentsMissing
      ? el("span", { class: "confirm-dialog-note is-warning" }, t("Attachments are not restored."))
      : null,
  ].filter(Boolean);
  return {
    title: REWIND_CONFIRM_TITLE,
    message,
    confirmLabel: t("Rewind"),
    cancelLabel: t("Cancel"),
    tone: "primary",
  };
}

/**
 * Replaces the open conversation with a new, unsent one prepared from `draft` (rewind and fork share it). `typing` says
 * the owner asked for the message box's text to edit it (rewind): the box takes the focus on touch too.
 */
export function startDraftConversation(chat, draft, { typing = false } = {}) {
  chat.rewindDraft = draft;
  chat.rewindContext = draft.kept;
  chat.conversationKey = null;
  chat.sourceProvider = null;
  chat.sourceRuntimeSessionId = null;
  chat.sessionTitle = null;
  chat.sessionCustomTitle = null;
  chat.sessionAutoTitle = null;
  chat.turns = [];
  chat.lastRunTarget = null;
  chat.sessionLastModel = null;
  chat.handoff = draft.divider;
  chat.pendingHandoff = null;
  // 送信済みの札は写しを持つ (添付し直しても、元の turn の札は変えない)。
  chat.attachments = draft.attachments.map((item) => (item.upload?.sent ? { ...item, upload: { ...item.upload } } : item));
  chat.textarea.value = draft.text;
  chat.sessionEvents?.setTurns([]);
  chat.showDelegatedFrom(null);
  turnStore.setOpenConversation(null);
  chat.bindLiveTurn(null);
  chat.resetSettingsBaseline();
  chat.resetPanels?.();
  chat.renderAttachments();
  chat.updateHeader();
  chat.renderTurns();
  chat.renderSessionList?.();
  chat.fitTextarea?.();
  chat.syncSendButton();
  replaceChatHash();
  (typing ? chat.textarea : openingFocus(chat.textarea))?.focus();
  // 期限で Host から消えた札は「添付し直し」になる。
  for (const item of chat.attachments) if (item.upload) void verifyUpload(item.upload);
}

// The rewind buttons on screen. While the older turns are read for one of them, none can be pressed.
const rewindButtons = new WeakMap();

function setRewindButtonsDisabled(chat, disabled) {
  for (const button of rewindButtons.get(chat) ?? []) {
    if (!button.isConnected) rewindButtons.get(chat).delete(button);
    else button.disabled = disabled;
  }
}

/**
 * Rewind and Fork keep every turn before their cut, so the turns not loaded yet are read first (the screen shows only
 * the newest page). True when all are loaded; otherwise the reason is shown (unless the conversation is gone) and
 * nothing is done. The rewind buttons wait (disabled) meanwhile.
 */
async function loadEveryTurn(chat) {
  if (!chat.history?.hasOlder()) return true;
  const source = chat.conversationKey;
  chat.loadingEveryTurn = true;
  setRewindButtonsDisabled(chat, true);
  let result;
  try {
    result = await chat.history.loadAllOlder();
  } finally {
    chat.loadingEveryTurn = false;
    setRewindButtonsDisabled(chat, false);
  }
  if (chat.isAlive() && chat.conversationKey !== source) return false;
  if (!result.ok && chat.isAlive()) {
    chat.errorArea.replaceChildren(errorLine(t`Could not load the older turns, so nothing was changed: ${result.reason}.`));
  }
  return result.ok && chat.isAlive();
}

/**
 * Forks the open conversation: a new conversation that keeps its finished turns.
 * Resolves true once forked, false when it cannot be forked right now, null when reading the older turns failed (the
 * reason is in the page's error area already), and undefined when a read for Fork or Rewind is under way (ignored).
 */
export async function forkConversation(chat) {
  if (chat.loadingEveryTurn) return undefined;
  if (chat.loadingSelection || forkBlocker({ turns: chat.turns, running: chat.isStreaming() })) return false;
  const source = chat.conversationKey;
  if (!await loadEveryTurn(chat)) return chat.isAlive() && chat.conversationKey === source ? null : undefined;
  if (forkBlocker({ turns: chat.turns, running: chat.isStreaming() })) return false;
  const draft = forkDraft({
    source: chat.conversationKey, provider: chat.sourceProvider, runtime: chat.sourceRuntimeSessionId,
    turns: chat.turns, inherited: chat.rewindContext,
    text: chat.textarea.value, attachments: chat.attachments,
  });
  if (!draft) return false;
  startDraftConversation(chat, draft);
  return true;
}

export function rewindButton(chat, turn) {
  const source = chat.conversationKey;
  const options = () => ({ source, running: chat.isStreaming() });
  if (!canRewind(turn, { source, running: false })) return null;
  const button = el("button", {
    type: "button",
    class: "btn btn-sm btn-quiet chat-rewind-action",
    "aria-label": REWIND_LABEL,
    title: REWIND_LABEL,
  }, "↺");
  button.hidden = !canRewind(turn, options());
  if (!rewindButtons.has(chat)) rewindButtons.set(chat, new Set());
  rewindButtons.get(chat).add(button);
  button.disabled = Boolean(chat.loadingEveryTurn);
  button.addEventListener("click", async () => {
    // While a reopened conversation shows its last known state, its settings are not here yet.
    if (!canRewind(turn, options()) || chat.loadingEveryTurn || chat.loadingSelection) return;
    if (!await loadEveryTurn(chat)) return;
    if (!chat.isAlive() || chat.conversationKey !== source || !canRewind(turn, options())) return;
    const draft = rewindDraft({
      source, provider: chat.sourceProvider, runtime: chat.sourceRuntimeSessionId,
      turns: chat.turns, inherited: chat.rewindContext,
    }, turn);
    if (!draft) return;
    // Cancelled: the turns read for it stay without their events; each bubble reads its own when it comes near.
    if (!await confirmDialog(rewindConfirmOptions(draft.attachmentsMissing))) return;
    if (!chat.isAlive() || chat.conversationKey !== source || !canRewind(turn, options())) return;
    startDraftConversation(chat, draft, { typing: true });
  });
  return button;
}

export function rewindContextView(turns = []) {
  if (!turns.length) return null;
  return el("div", { class: "chat-rewind-context", "aria-label": t("Kept conversation context") },
    el("div", { class: "chat-rewind-context-head small muted", "aria-hidden": "true" }, t("Kept context · read-only")),
    ...turns.flatMap((turn) => renderHistoricalTurn({ ...turn, id: null })));
}
