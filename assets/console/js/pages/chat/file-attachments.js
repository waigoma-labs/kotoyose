// 入力欄のファイルの札と、送信の前後の後始末。状態の決まりは file-attachment-model.js、送るのは file-uploads.js。

import { el } from "../../core/dom.js";
import { formatBytes } from "./attachments.js";
import { conversationDraftKey, dropFromDrafts, loadDraft, saveDraft } from "./draft-store.js";
import {
  CONSENT_FILES_NOTE, fileCard, fileItems, fileRefusal, filesBlockedReason, MAX_FILES_PER_MESSAGE, PHASE, uploadTarget,
} from "./file-attachment-model.js";
import { createUpload, reattachUpload, retryUpload, verifyUpload } from "./file-uploads.js";
import { effectiveConnection, SELECTION_MODE, workspaceOf } from "./selection/selection-model.js";
import { HOST, machineOf } from "./selection/folder-model.js";
import { turnStore } from "./turn-store.js";
import { isLiveTurnStatus } from "./turn-status.js";

/** 今の選択での送り先。モデルや場所がまだ決まらないうちは送り先なし (Retry で取り直す)。 */
export function currentTarget(chat) {
  if (chat.loadingSelection || chat.defaultAliasProblem) return { body: null, machine: null };
  return uploadTarget(chat.selection, chat.catalog);
}

/** 今の接続にファイルを渡せない理由 (null: 渡せる、または Host が決める)。 */
export function currentRefusal(chat) {
  const { selection, catalog } = chat;
  if (!selection || chat.loadingSelection) return null;
  const traits = selection.mode === SELECTION_MODE.ALIAS
    ? catalog?.aliases?.find(({ name }) => name === selection.alias)
    : effectiveConnection(selection, catalog);
  const place = catalog?.places?.find(({ name }) => name === selection.place);
  return fileRefusal(traits, {
    onHost: !place || machineOf(place) === HOST,
    consent: selection.trainingWorkspace === true,
    hasFolder: selection.noFolder !== true && Boolean(selection.folder),
  });
}

/** ファイルがあるせいで送れない理由 (空なら送れる)。 */
export function filesBlocked(chat) {
  if (!chat.attachments.some((item) => item.kind === "file")) return "";
  return filesBlockedReason(chat.attachments, { machine: currentTarget(chat).machine, refusal: currentRefusal(chat) });
}

/** 同意の帯に添える注意書き (ファイルがあり、同意を出せる接続のときだけ)。 */
export function consentFilesNote(chat) {
  if (!chat.selection || !chat.attachments.some((item) => item.kind === "file")) return "";
  return workspaceOf(chat.selection, chat.catalog).consentable ? CONSENT_FILES_NOTE : "";
}

/** 札の下に出す、ファイル全体についての理由 (接続が受け取れない・数が多い)。 */
export function filesWarnings(chat) {
  const files = fileItems(chat.attachments);
  if (!files.length) return [];
  const tooMany = files.length > MAX_FILES_PER_MESSAGE
    ? `You can attach up to ${MAX_FILES_PER_MESSAGE} files per message. Remove some.` : null;
  return [currentRefusal(chat), tooMany].filter(Boolean);
}

/**
 * ファイルの札。進み具合のたびに作り直さず、`update` で中身だけを書き換える (ボタンのフォーカスを保つ)。
 * `update` は状態の段が変わったら true。
 */
export function fileChip(chat, item, onRemove) {
  const { upload } = item;
  const status = el("span", { class: "small muted chat-attach-status", hidden: true });
  const action = el("button", { type: "button", class: "btn btn-sm chat-attach-action", hidden: true });
  const remove = el("button", { type: "button", class: "chat-attach-remove", onclick: onRemove }, "×");
  const reason = el("span", { class: "error small chat-attach-reason", role: "status", hidden: true });
  const node = el("span", { class: "chip chat-attach-chip chat-attach-file" },
    el("span", { class: "chat-attach-name" }, item.name),
    el("span", { class: "mono small muted" }, formatBytes(item.size)),
    status, action, remove, reason);
  let phase = null;
  let act = "";

  action.addEventListener("click", () => {
    const target = currentTarget(chat);
    if (act === "retry") retryUpload(upload, target);
    else if (act === "reattach") reattachUpload(upload, target);
  });

  function update() {
    const card = fileCard(upload.state, { machine: currentTarget(chat).machine, hasSource: Boolean(upload.source) });
    act = card.action;
    status.textContent = card.status;
    status.hidden = !card.status;
    reason.textContent = card.reason;
    reason.hidden = !card.reason;
    action.textContent = act === "retry" ? "Retry" : "Attach again";
    action.hidden = !act;
    action.setAttribute("aria-label", `${action.textContent}: ${item.name}`);
    const running = upload.state.phase === PHASE.uploading || upload.state.phase === PHASE.delivering;
    remove.setAttribute("aria-label", running ? `Cancel upload of ${item.name}` : `Remove ${item.name}`);
    remove.setAttribute("title", running ? "Cancel upload" : "Remove");
    if (card.progress === null) node.removeAttribute("data-progress");
    else node.setAttribute("data-progress", String(card.progress));
    node.style.setProperty("--chat-attach-progress", `${card.progress ?? 0}%`);
    const changed = phase !== upload.state.phase;
    phase = upload.state.phase;
    return changed;
  }
  update();
  return { node, upload, update };
}

/** 添付を付けた場所 (会話か新規チャットの下書き)。読み込みの間に移ったかを見分ける。 */
export const attachmentOwner = (chat) => ({
  key: chat.conversationKey ?? null,
  draftKey: chat.conversationKey ? conversationDraftKey(chat.conversationKey) : chat.draftKey,
  rewind: chat.rewindDraft ?? null,
});

/**
 * `source` をファイル添付にする。付けた場所から移っていたら、その場所の下書きに足す (別の会話には付けない)。
 * @returns {string|null} 付けられない理由
 */
export function addFileAttachment(chat, source, { owner, target }) {
  const now = attachmentOwner(chat);
  // 画面ごと離れた場合は同じ入力欄に足し、呼び出し側の下書きの保存に任せる (テキストの添付と同じ)。
  const here = now.key === owner.key && now.draftKey === owner.draftKey && now.rewind === owner.rewind;
  // 保存しない下書き (rewind) を離れていたら、付ける場所がもう無い。
  if (owner.rewind && (!here || chat.isAlive?.() === false)) return null;
  const stored = here ? null : loadDraft(owner.draftKey) ?? { text: "", attachments: [], selection: null };
  const attachments = here ? chat.attachments : stored.attachments;
  if (fileItems(attachments).length >= MAX_FILES_PER_MESSAGE) {
    return `You can attach up to ${MAX_FILES_PER_MESSAGE} files per message.`;
  }
  attachments.push({ kind: "file", name: source.name, size: source.size, upload: createUpload(source, target) });
  if (!here) saveDraft(owner.draftKey, stored);
  return null;
}

// ---- 送信の後始末 ----

let openComposer = null;

/** 画面に出ている入力欄。送れなかった添付を戻す先にする。戻り値で外す。 */
export function registerComposer(chat) {
  openComposer = chat;
  return () => {
    if (openComposer === chat) openComposer = null;
  };
}

/** 送信かキューが受け付けた: 以後は Host の持ち物なので取り消さず、下書きに残った写しも外す。 */
export function markSent(attachments) {
  for (const { upload } of fileItems(attachments)) {
    upload.sent = true;
    dropFromDrafts(upload);
  }
}

const holds = (list, item) => list.some((other) => other === item || (item.upload && other.upload === item.upload));

/** 送れなかった本文と添付を、その会話の入力欄 (画面に無ければ下書き) に戻す。 */
function restore(key, text, attachments) {
  const chat = openComposer;
  if (chat && chat.isAlive?.() !== false && chat.conversationKey === key) {
    chat.attachments = [...attachments.filter((item) => !holds(chat.attachments, item)), ...chat.attachments];
    if (!chat.textarea.value) chat.textarea.value = text;
    chat.fitTextarea?.();
    chat.renderAttachments();
    chat.syncSendButton();
    chat.saveDraft?.();
  } else {
    const stored = loadDraft(conversationDraftKey(key)) ?? { text: "", attachments: [] };
    saveDraft(conversationDraftKey(key), {
      ...stored,
      text: stored.text || text,
      attachments: [...attachments.filter((item) => !holds(stored.attachments, item)), ...stored.attachments],
    });
  }
  for (const { upload } of fileItems(attachments)) void verifyUpload(upload);
}

/**
 * ファイルを付けて送った turn を見届ける。Host が受け付けたら確定し、受け付ける前に失敗したら札を戻す
 * (ファイルが無い送信は、何もしない)。
 */
export function watchFileSend(key, text, attachments) {
  if (!fileItems(attachments).length) return;
  let done = false;
  let unsubscribe = () => {};
  const settled = (record) => {
    if (done || !record || (!record.turnId && isLiveTurnStatus(record.status))) return;
    done = true;
    unsubscribe();
    // 受け付ける前の失敗は turn の id が無い。
    if (!record.turnId && record.error) restore(key, text, attachments);
    else markSent(attachments);
  };
  unsubscribe = turnStore.subscribe(key, settled);
  settled(turnStore.get(key));
}
