import { bytesLabel } from "../../core/format.js";
import { adoptedFolder } from "./host-sync.js";
import { mountDraft } from "./draft.js";
import { mountSendNotice } from "./send-notice.js";
import { mountQueue } from "./queue.js";
import {
  enterQueues, queueBlockedReason, sendAction, sendButtonFace, stopElapsedMs, stopShownSince, stopTooSoon,
} from "./queue-model.js";
import { api } from "../../core/api.js";
import { icon } from "../../components/icons.js";
import { el, svgEl } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { keepsUnsaved } from "../../core/unsaved.js";
import { errorLine } from "../../components/states.js";
import { mountSelectionRow } from "./composer-row.js";
import { mountContextMeter } from "./context-meter.js";
import { sendKeyHint, shouldSubmitOnEnter, softKeyboardVisible } from "./enter-policy.js";
import { loadSendKey } from "./chat-preferences.js";
import { selectionInfo, savePreferredModel } from "./helpers.js";
import { readAttachments } from "./attachments.js";
import { draftsHold } from "./draft-store.js";
import {
  addFileAttachment, attachmentOwner, currentTarget, fileConsentNotice, discardRewindUploads, fileChip, filesBlocked,
  filesWarnings, uploadAnnouncer,
} from "./file-attachments.js";
import { isConfirming, registerComposer } from "./file-send.js";
import { discardUpload, subscribeUploads } from "./file-uploads.js";
import { AUTO_UNSUPPORTED, settingsPatch, settleAutoApproval, validateSelection } from "./selection/selection-model.js";
import { folderFlagStore } from "./selection/workspace-model.js";

function removeAttachment(chat, idx) {
  const [removed] = chat.attachments.splice(idx, 1);
  chat.renderAttachments();
  chat.syncSendButton();
  chat.saveDraft?.();
  // 別の下書きも同じ札を持っていれば、upload は残す。
  if (removed?.upload && !draftsHold(removed.upload)) discardUpload(removed.upload);
}

function attachmentChip(chat, item, idx) {
  const remove = el("button", {
    type: "button", class: "chat-attach-remove", "aria-label": t`Remove ${item.name}`,
  }, "×");
  remove.addEventListener("click", () => removeAttachment(chat, idx));
  return el("span", { class: "chip chat-attach-chip" },
    item.kind === "image" ? el("img", { class: "chat-attach-thumb", src: item.dataUrl, alt: "" }) : null,
    el("span", {}, item.name),
    el("span", { class: "mono small muted" }, bytesLabel(item.size)),
    remove);
}

/** The files' part of the consent strip: it changes with the attachments, the selection and what was sent before. */
function syncFileConsent(chat) {
  const { filesConsent, note } = fileConsentNotice(chat);
  chat.sendNotice.setFilesConsent(filesConsent && { ...filesConsent, onChange: (allowed) => chat.chooseFilesConsent(allowed) });
  chat.sendNotice.setFiles(note);
}

/** The attach button, the file input, the attachment list; installs `chat.renderAttachments` and returns `addFiles` for paste / drop. */
function buildAttachments(chat) {
  const list = el("div", { class: "chat-attachments", hidden: true });
  const fileInput = el("input", { type: "file", multiple: true, hidden: true, "aria-label": t("Attach files") });
  const button = el("button", { type: "button", class: "btn btn-sm chat-attach-btn", "aria-label": t("Attach files"), title: t("Attach files") },
    svgEl("svg", { width: 14, height: 14, viewBox: "0 0 16 16", "aria-hidden": "true", stroke: "currentColor", "stroke-width": 1.8, "stroke-linecap": "round", fill: "none" },
      svgEl("path", { d: "M8 3V13" }),
      svgEl("path", { d: "M3 8H13" })));
  button.addEventListener("click", () => fileInput.click());

  let fileChips = [];
  const announcer = uploadAnnouncer();
  // 外した札の × にフォーカスがあったら、次の札の × (無ければ添付ボタン) へ移す。
  function removeFile(chip, idx) {
    const focused = globalThis.document?.activeElement === chip.remove;
    const at = fileChips.indexOf(chip);
    removeAttachment(chat, idx);
    if (focused) (fileChips[Math.min(at, fileChips.length - 1)]?.remove ?? button).focus();
  }
  chat.renderAttachments = function() {
    list.hidden = chat.attachments.length === 0;
    syncFileConsent(chat);
    fileChips = [];
    if (!chat.attachments.length) {
      list.replaceChildren();
      return;
    }
    const info = selectionInfo(chat);
    const hasUnsupportedImage = !info.supportsImages && chat.attachments.some((item) => item.kind === "image");
    const chips = chat.attachments.map((item, idx) => {
      if (item.kind !== "file") return attachmentChip(chat, item, idx);
      const chip = fileChip(chat, item, () => removeFile(chip, idx), announcer.say);
      fileChips.push(chip);
      return chip.node;
    });
    const warn = hasUnsupportedImage
      ? el("p", { class: "error small" }, t`${info.driver} does not support image attachments. Switch model or remove images.`)
      : null;
    const fileWarns = filesWarnings(chat).map((text) => el("p", { class: "error small" }, text));
    list.replaceChildren(...[el("div", { class: "chips" }, chips), warn, ...fileWarns].filter(Boolean));
  };

  const unsubscribeUploads = subscribeUploads((upload) => {
    let changed = false;
    for (const chip of fileChips) {
      if (chip.upload === upload) changed = chip.update() || changed;
    }
    // 送れるかどうかは段が変わったときだけ変わる。
    if (changed) chat.syncSendButton?.();
  });
  const unregister = registerComposer(chat);
  const release = keepsUnsaved(() => Boolean(chat.isAlive?.() !== false
    && (chat.textarea.value || chat.attachments.length || chat.rewindDraft || chat.forking)));
  chat.composerCleanup = () => {
    release();
    chat.queue.cleanup();
    discardRewindUploads(chat);
    unsubscribeUploads();
    unregister();
  };
  chat.filesBlocked = () => filesBlocked(chat);

  async function addFiles(fileList) {
    chat.errorArea.replaceChildren();
    // ファイル添付の付け先と送り先は、選んだ時点のもの (中身を読む間に会話や場所が変わることがある)。
    const attach = { owner: attachmentOwner(chat), target: currentTarget(chat) };
    await readAttachments(fileList, () => chat.attachments, (file) => {
      const problem = addFileAttachment(chat, file, attach);
      if (problem) chat.errorArea.replaceChildren(errorLine(problem));
    });
    chat.renderAttachments();
    chat.syncSendButton();
    chat.saveDraft?.();
  }

  fileInput.addEventListener("change", async () => {
    if (fileInput.files?.length) await addFiles(fileInput.files);
    fileInput.value = "";
  });
  return { list, live: announcer.node, fileInput, button, addFiles };
}

/** The message box and Send / Stop button; installs `chat.textarea` and `chat.syncSendButton`. */
function buildMessageInput(chat, addFiles) {
  chat.textarea = el("textarea", {
    class: "input chat-input",
    rows: 1,
    placeholder: t("Message…"),
    title: sendKeyHint(loadSendKey()),
    "aria-label": t("Message"),
  });
  // Called after the Preferences dialog saves a new send key, so the tooltip matches without a reload.
  chat.syncSendKeyHint = () => chat.textarea.setAttribute("title", sendKeyHint(loadSendKey()));
  // The box grows with its text up to 40% of the window, then scrolls; an empty box returns to its CSS height.
  chat.fitTextarea = () => {
    const { style } = chat.textarea;
    if (!style) return;
    style.height = "";
    if (!chat.textarea.value) return;
    style.height = "auto";
    const limit = Math.round((globalThis.innerHeight || 800) * 0.4);
    if (chat.textarea.scrollHeight) style.height = `${Math.min(chat.textarea.scrollHeight, limit)}px`;
  };
  const sendBtn = el("button", { type: "submit", class: "btn btn-primary chat-send-btn" });
  // Console view shows the glyph; the focus view swaps it for the arrow icon (Stop keeps its square).
  const arrow = icon("arrow-up");
  let face = null;
  const setFace = (glyph, className, disabled) => {
    if (face !== glyph) {
      face = glyph;
      sendBtn.replaceChildren(el("span", { class: "chat-send-icon fx-icon" }, arrow), el("span", { class: "chat-send-glyph" }, glyph));
    }
    sendBtn.className = className;
    sendBtn.disabled = disabled;
  };
  setFace("↑", "btn btn-primary chat-send-btn", false);

  // Why Send is blocked: a small tab on the box's top edge, so the box keeps its height.
  const reasonLine = el("p", { class: "chat-composer-tab", role: "status", hidden: true });

  chat.syncSendButton = function() {
    syncFileConsent(chat);
    // Runs when a turn starts and ends, which is when the subscription's usage moves.
    chat.syncQuota?.();
    for (const action of chat.messagesEl?.querySelectorAll(".chat-rewind-action") ?? []) {
      action.hidden = chat.isStreaming();
    }
    const reason = chat.defaultAliasProblem || (validateSelection(chat.selection, chat.catalog)[0] ?? "");
    // The fallback note of the conversation it was made in is shown in the same tab, but it never blocks Send.
    const note = chat.approvalNote?.key === chat.conversationKey ? chat.approvalNote.text : "";
    const shown = reason || note;
    reasonLine.textContent = shown;
    // An open picker is where the reason gets fixed, so the tab steps aside meanwhile.
    reasonLine.hidden = Boolean(chat.loadingSelection || !shown || chat.selectionPopupOpen);
    chat.sendNotice.setReason(reasonLine.hidden ? "" : shown);
    reasonLine.title = shown;
    const streaming = Boolean(chat.isStreaming?.());
    const hasContent = Boolean(chat.textarea.value.trim() || chat.attachments.length);
    const info = selectionInfo(chat);
    const blockedByImage = !info.supportsImages && chat.attachments.some((item) => item.kind === "image");
    const fileReason = filesBlocked(chat);
    // While a turn runs, text in the box turns Stop into Queue (queue.js: it goes into the running turn, or else the queue), but only when it can be queued: a running
    // turn can always be stopped, and the title says why the text cannot wait in the queue.
    const forkOnSend = Boolean(chat.shouldForkOnSend?.());
    const queueBlocked = streaming ? queueBlockedReason({
      forking: chat.forking, deleting: chat.deleting, loading: chat.loadingSelection, forkOnSend,
      forkBlocked: chat.forkBlockedReason, selectionReason: reason, noModel: !chat.requestModel(),
      imageUnsupported: blockedByImage, filesBlocked: fileReason,
    }) : "";
    const mode = sendAction({ streaming, stopping: Boolean(chat.isStopping?.()), hasContent, queueBlocked });
    // A send for this conversation that is still waiting (steer or queue) holds the button until it settles.
    const sending = Boolean(chat.queue?.isSending?.());
    const checking = isConfirming(chat.conversationKey);
    const cannotSend = Boolean(chat.deleting || chat.loadingSelection) || !chat.requestModel() || Boolean(reason) || blockedByImage || Boolean(fileReason) || chat.forkBlockedReason != null || sending || checking;
    const face = sendButtonFace({
      action: mode,
      blocked: mode === "send" ? cannotSend || !hasContent : cannotSend,
      forkOnSend, hasContent, queueBlocked,
      sendBlocked: checking ? t("checking whether the previous message arrived") : fileReason,
    });
    chat.sendAction = { mode, disabled: face.disabled };
    chat.stopShown = stopShownSince(chat.stopShown, { key: chat.conversationKey, mode, now: performance.now() });
    sendBtn.setAttribute("aria-label", face.label);
    sendBtn.setAttribute("title", face.title);
    if (sending) sendBtn.setAttribute("aria-busy", "true");
    else sendBtn.removeAttribute("aria-busy");
    if (chat.forking) {
      setFace("↑", "btn btn-primary chat-send-btn", true);
    } else {
      setFace(face.glyph, face.danger ? "btn btn-danger chat-send-btn" : "btn btn-primary chat-send-btn", face.disabled);
    }
    chat.queue?.follow();
  };

  chat.textarea.addEventListener("input", () => {
    chat.syncSendButton();
    chat.fitTextarea();
    chat.saveDraft?.();
  });

  chat.textarea.addEventListener("paste", (event) => {
    const files = event.clipboardData?.files;
    if (files && files.length) {
      event.preventDefault();
      void addFiles(files);
    }
  });

  chat.textarea.addEventListener("keydown", (event) => {
    // Judged on every key press: the on-screen keyboard can open and close at any time.
    if (shouldSubmitOnEnter(event, { sendKey: loadSendKey(), softKeyboard: softKeyboardVisible(globalThis) })) {
      event.preventDefault();
      if (enterQueues({ action: chat.sendAction?.mode, disabled: sendBtn.disabled })) void chat.queue.submit();
      else if (!chat.isStreaming?.() && !sendBtn.disabled) void chat.submitMessage();
    }
  });
  return { sendBtn, reasonLine };
}

function wireComposerForm(chat, addFiles, sendBtn) {
  chat.composerForm.addEventListener("dragover", (event) => { event.preventDefault(); });
  chat.composerForm.addEventListener("drop", (event) => {
    event.preventDefault();
    if (event.dataTransfer?.files?.length) void addFiles(event.dataTransfer.files);
  });
  chat.composerForm.addEventListener("submit", (event) => {
    event.preventDefault();
    if (chat.isStreaming?.()) {
      if (enterQueues({ action: chat.sendAction?.mode, disabled: sendBtn.disabled })) void chat.queue.submit();
      else if (chat.sendAction?.mode === "stop" && !chat.isStopping?.() && !chat.forking) {
        const elapsed = stopElapsedMs(chat.stopShown, { key: chat.conversationKey, now: performance.now() });
        if (!stopTooSoon(elapsed)) void chat.stopStream?.({ source: "composer", ...(elapsed != null && { elapsed_ms: elapsed }) });
      }
      return;
    }
    if (!sendBtn.disabled) void chat.submitMessage();
  });
}

export function mountComposer(chat) {
  let pendingSave = Promise.resolve();
  let saveRevision = 0;
  let settingsSaveError = null;
  let savedSettings;
  // "No folder" and the consent for a model that may train on the data are kept per conversation in this browser.
  chat.folderFlags = folderFlagStore();
  chat.saveFolderFlags = () => {
    const { noFolder, trainingWorkspace, trainingFiles } = chat.selection;
    if (chat.conversationKey) chat.folderFlags.set(chat.conversationKey, { noFolder, trainingWorkspace, trainingFiles });
  };
  chat.resetSettingsBaseline = (selection = chat.selection) => { savedSettings = settingsPatch(selection); };
  function applySelection(selection, onlyField = null) {
    const fields = settingsPatch(selection);
    const current = settingsPatch(chat.selection);
    // The connection is not saved with the settings here: the server stores the one each turn asks for, so a reopened
    // conversation resumes on what it ran with. It is compared apart.
    if (!onlyField && selection.alias === chat.selection.alias && selection.connection === chat.selection.connection
      && selection.noFolder === chat.selection.noFolder && selection.trainingWorkspace === chat.selection.trainingWorkspace
        && selection.trainingFiles === chat.selection.trainingFiles
      && Object.keys(fields).every((key) => fields[key] === current[key])) return;
    const key = chat.conversationKey;
    const baseline = savedSettings ??= current;
    chat.selection = selection;
    chat.saveFolderFlags();
    if (key) savePreferredModel(selection.mode === "alias" ? selection.alias : selection.model);
    chat.syncSelectionRow();
    chat.updateHeader();
    chat.renderAttachments();
    void chat.syncHandoffBanner();
    chat.syncSendButton();
    chat.saveDraft?.();

    if (!key) return;
    const revision = ++saveRevision;
    const save = pendingSave.then(async () => {
      try {
        const changes = Object.fromEntries(Object.entries(fields).filter(([field, value]) => (!onlyField || field === onlyField) && baseline[field] !== value));
        if (!Object.keys(changes).length) return true;
        await api.putSessionSettings({ conversation_key: key, ...changes });
        Object.assign(baseline, changes);
        if (settingsSaveError && chat.isAlive() && chat.conversationKey === key && revision === saveRevision) {
          settingsSaveError.remove();
          settingsSaveError = null;
        }
        return true;
      } catch (err) {
        if (onlyField) {
          if (chat.isAlive() && chat.conversationKey === key && revision === saveRevision) {
            chat.selection = { ...chat.selection, [onlyField]: baseline[onlyField] };
            chat.syncSelectionRow();
          }
          throw err;
        }
        if (!chat.isAlive() || chat.conversationKey !== key || revision !== saveRevision) return;
        settingsSaveError?.remove();
        settingsSaveError = errorLine(err.message);
        chat.errorArea.append(settingsSaveError);
        return false;
      }
    });
    pendingSave = save.catch(() => {});
    return save;
  }
  // Waits for a save in flight, so a folder the user has just picked is compared as theirs.
  chat.adoptSavedFolder = (key, cwd) => {
    const adopt = pendingSave.then(() => {
      if (!savedSettings || !chat.isAlive() || chat.conversationKey !== key) return;
      const next = adoptedFolder(chat.selection, savedSettings.cwd, cwd);
      if (!next) return;
      chat.selection = next;
      savedSettings.cwd = cwd;
      chat.saveFolderFlags();
      chat.syncSelectionRow();
      chat.updateHeader();
      chat.renderAttachments();
    });
    pendingSave = adopt.catch(() => {});
    return adopt;
  };
  chat.chooseFilesConsent = (allowed) => applySelection({ ...chat.selection, trainingFiles: allowed });
  chat.moveToProject = (project) => applySelection({ ...chat.selection, project }, "project");
  chat.sendNotice = mountSendNotice();
  chat.queue = mountQueue(chat);
  const attachments = buildAttachments(chat);
  const { sendBtn, reasonLine } = buildMessageInput(chat, attachments.addFiles);
  // Any choice in a picker is the owner choosing again, which ends a blocked default alias.
  const choose = (picked) => {
    const blocked = Boolean(chat.defaultAliasProblem);
    chat.defaultAliasProblem = null;
    // A target that cannot run Auto puts the approval back; the reason line says so instead of Send failing with 422.
    const { selection, fellBack } = settleAutoApproval(chat.selection, picked, chat.catalog, { fresh: !chat.conversationKey });
    chat.approvalNote = fellBack ? { key: chat.conversationKey, text: t`Auto approval is off: ${AUTO_UNSUPPORTED.toLowerCase()}` } : null;
    const saved = applySelection(selection);
    if (blocked) {
      chat.syncSelectionRow();
      chat.updateHeader();
      chat.refreshWelcome?.();
      chat.syncSendButton();
    }
    return saved;
  };
  // The ring opens the Context tab; the page root wires `chat.openContext` (the Context tab, in both views).
  const meter = mountContextMeter(() => chat.openContext?.());
  chat.updateContextMeter = (context) => meter.update(context, { show: Boolean(chat.conversationKey) });
  const { top, row, teardown: stopRow } = mountSelectionRow(chat, choose, {
    attach: attachments.button, send: sendBtn, meter: meter.node,
    onPopup: (open) => {
      chat.selectionPopupOpen = open;
      chat.syncSendButton();
    },
  });

  const cleanup = chat.composerCleanup;
  chat.composerCleanup = () => {
    stopRow();
    cleanup();
  };

  chat.composerForm = el("form", { class: "chat-composer", "data-unsaved": "own" },
    chat.sendNotice.node,
    chat.queue.node,
    el("div", { class: "chat-composer-box" },
      reasonLine,
      attachments.list,
      attachments.live,
      attachments.fileInput,
      top,
      chat.textarea,
      row));
  wireComposerForm(chat, attachments.addFiles, sendBtn);
  mountDraft(chat);
}
