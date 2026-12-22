// 入力欄のファイルの札と、送信の前後の後始末。状態の決まりは file-attachment-model.js、送るのは file-uploads.js。

import { el } from "../../core/dom.js";
import { formatBytes } from "./attachments.js";
import { conversationDraftKey, draftsHold, loadDraft, sameSelection, saveDraft } from "./draft-store.js";
import {
  CONSENT_FILES_NOTE, fileCard, fileItems, fileRefusal, filesBlockedReason, MAX_FILES_PER_MESSAGE, PHASE, uploadTarget,
} from "./file-attachment-model.js";
import { createUpload, discardUpload, reattachUpload, retryUpload } from "./file-uploads.js";
import { effectiveConnection, SELECTION_MODE, workspaceOf } from "./selection/selection-model.js";
import { HOST, machineOf } from "./selection/folder-model.js";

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
  // 送れなかった送信の断り書きは、戻した札が持つ。
  return [currentRefusal(chat), tooMany, ...new Set(files.map((item) => item.notice))].filter(Boolean);
}

/**
 * ファイルの札。進み具合のたびに作り直さず、`update` で中身だけを書き換える (ボタンのフォーカスを保つ)。
 * `update` は状態の段が変わったら true。
 */
export function fileChip(chat, item, onRemove, say) {
  const { upload } = item;
  const status = el("span", { class: "small muted chat-attach-status", hidden: true });
  const action = el("button", { type: "button", class: "btn btn-sm chat-attach-action", hidden: true });
  const remove = el("button", { type: "button", class: "chat-attach-remove", onclick: onRemove }, "×");
  const reason = el("span", { class: "error small chat-attach-reason", hidden: true });
  // 読み上げは状態、理由、ボタンの順。見た目では理由を下の行に置く (chat.css の order)。
  const node = el("span", { class: "chip chat-attach-chip chat-attach-file" },
    el("span", { class: "chat-attach-name" }, item.name),
    el("span", { class: "mono small muted" }, formatBytes(item.size)),
    status, reason,
    // 2 つのボタンは一緒に折り返す (狭い画面で × だけが次の行に落ちないように)。
    el("span", { class: "chat-attach-actions" }, action, remove));
  let phase = null;
  let act = "";

  action.addEventListener("click", () => {
    const target = currentTarget(chat);
    if (act === "retry") retryUpload(upload, target);
    else if (act === "reattach") reattachUpload(upload, target);
  });

  function update() {
    const refused = item.refusal && sameSelection(item.refusal.selection, chat.selection) ? item.refusal.message : "";
    const card = fileCard(upload.state, {
      machine: currentTarget(chat).machine, hasSource: Boolean(upload.source), refusal: refused,
    });
    const focused = globalThis.document?.activeElement === action;
    act = card.action;
    status.textContent = card.status;
    status.hidden = !card.status;
    reason.textContent = card.reason;
    reason.hidden = !card.reason;
    action.textContent = act === "retry" ? "Retry" : "Attach again";
    action.hidden = !act;
    action.setAttribute("aria-label", `${action.textContent}: ${item.name}`);
    // 押したボタンが消えるときは、同じ札の × にフォーカスを移す。
    if (focused && action.hidden) remove.focus();
    const running = upload.state.phase === PHASE.uploading || upload.state.phase === PHASE.delivering;
    remove.setAttribute("aria-label", running ? `Cancel upload of ${item.name}` : `Remove ${item.name}`);
    remove.setAttribute("title", running ? "Cancel upload" : "Remove");
    if (card.progress === null) node.removeAttribute("data-progress");
    else node.setAttribute("data-progress", String(card.progress));
    node.style.setProperty("--chat-attach-progress", `${card.progress ?? 0}%`);
    say?.(upload, item.name, card);
    const changed = phase !== upload.state.phase;
    phase = upload.state.phase;
    return changed;
  }
  update();
  return { node, upload, update, remove };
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

/** 保存しない下書き (rewind / Fork) を離れる: どの下書きも持たない upload は Host からも消す。 */
export function discardRewindUploads(chat) {
  if (!chat.rewindDraft) return;
  for (const { upload } of fileItems(chat.attachments)) {
    if (!draftsHold(upload)) discardUpload(upload);
  }
}

/**
 * 進み・完了・札の理由の読み上げ。札は作り直されるので、入力欄に 1 つだけ置く。進みは半分と完了だけ読む。
 * @returns {{ node: HTMLElement, say: (upload: object, name: string, card: object) => void }}
 */
export function uploadAnnouncer() {
  const node = el("div", { class: "sr-only chat-attach-live", role: "log", "aria-label": "Upload progress" });
  const said = new WeakMap(); // upload → { step, reason }
  const line = (text) => {
    node.append(el("p", {}, text));
    while (node.children.length > 5) node.children[0].remove();
  };
  function say(upload, name, card) {
    const step = upload.state.phase === PHASE.ready ? 2 : (card.progress ?? 0) >= 50 ? 1 : 0;
    const before = said.get(upload);
    if (card.reason && card.reason !== before?.reason) line(`${name}: ${card.reason}`);
    if (before && step > before.step) line(step === 2 ? `${name}: upload finished` : `${name}: 50% uploaded`);
    said.set(upload, { step, reason: card.reason });
  }
  return { node, say };
}
