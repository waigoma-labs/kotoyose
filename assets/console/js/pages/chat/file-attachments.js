// 入力欄のファイルの札と、送信の前後の後始末。状態の決まりは file-attachment-model.js、送るのは file-uploads.js。

import { el } from "../../core/dom.js";
import { bytesLabel } from "../../core/format.js";
import { t } from "../../core/i18n.js";
import { conversationDraftKey, draftsHold, loadDraft, sameSelection, saveDraft } from "./draft-store.js";
import {
  childName, CONSENT_FILES_NOTE, EARLIER_FILES_NOTE, fileCard, fileItems, fileRefusal, filesBlockedReason, isHistoryRefusal, MAX_FILES_PER_MESSAGE, PHASE, uploadTarget,
  viaHostNote, VIA_HOST_TITLE,
} from "./file-attachment-model.js";
import { createUpload, discardUpload, reattachUpload, retryUpload } from "./file-uploads.js";
import { effectiveConnection, SELECTION_MODE, workspaceOf } from "./selection/selection-model.js";
import { HOST, machineOf } from "./selection/folder-model.js";
import { turnStore } from "./turn-store.js";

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
  const onHost = !place || machineOf(place) === HOST;
  return fileRefusal(traits, {
    onHost,
    consent: (onHost ? selection.trainingWorkspace : selection.trainingFiles) === true,
    hasFolder: selection.noFolder !== true && Boolean(selection.folder),
  });
}

/** ファイルがあるせいで送れない理由 (空なら送れる)。 */
export function filesBlocked(chat) {
  if (!chat.attachments.some((item) => item.kind === "file")) return "";
  return filesBlockedReason(chat.attachments, { machine: currentTarget(chat).machine, refusal: currentRefusal(chat) });
}

/** 分岐の下書き (rewind) は、元の会話のファイルを引き継ぐ。 */
const historyKey = (chat) => chat.conversationKey ?? chat.rewindDraft?.request?.source_session ?? null;

/**
 * 会話の詳細の `has_files` を覚える (ページ分けに左右されない)。値の無い応答 (古い Host) は覚えない。
 * @param {string} key 読んだ会話
 */
export function noteHasFiles(chat, key, value) {
  if (typeof value === "boolean") chat.hasFiles = { key, value };
}

/** Host が会話のファイルを理由に断ったら、`has_files` を読み直すまでは「ある」とする (同意を出すため)。 */
export function noteHistoryRefusal(chat, message, key = historyKey(chat)) {
  if (key && isHistoryRefusal(message)) chat.hasFiles = { key, value: true };
}

/**
 * この会話で前にファイルを送っているか。Host の `has_files` と、開いたあとに送った分で決める。
 * Host が値を返さないときは、読み込んである turn で分かる範囲で決める。
 */
export function conversationHasFiles(chat) {
  const carries = (files, attachments) => Boolean(files?.length || attachments?.some((item) => item.kind === "file"));
  const key = historyKey(chat);
  const record = key ? turnStore.get(key) : null;
  noteHistoryRefusal(chat, record?.error, key);
  // 開いたまま送った分は、次に読むまで `has_files` に入らない。受け付けられなかった送信 (turn の番号が無い) は数えない。
  if (record?.turnId && carries(record.attachedFiles, record.attachments)) chat.hasFiles = { key, value: true };
  if (key && chat.hasFiles?.key === key) return chat.hasFiles.value;
  const turns = [...(chat.turns ?? []), ...(chat.rewindContext ?? [])];
  return turns.some((turn) => carries(turn.metadata?.attached_files, turn.id != null ? turn.attachments : null));
}

/**
 * 同意の帯のうちファイルの分。`filesConsent` は Child のファイルだけの同意を出すか (null: 出さない) とその値、
 * `note` は同意に添える注意書き。
 * @returns {{ filesConsent: { consent: boolean }|null, note: string }}
 */
export function fileConsentNotice(chat) {
  if (!chat.selection || chat.loadingSelection) return { filesConsent: null, note: "" };
  const attached = chat.attachments.some((item) => item.kind === "file");
  const earlier = conversationHasFiles(chat);
  if (!attached && !earlier) return { filesConsent: null, note: "" };
  const use = workspaceOf(chat.selection, chat.catalog);
  const notes = [use.consentable && attached ? CONSENT_FILES_NOTE : "", earlier ? EARLIER_FILES_NOTE : ""];
  return {
    filesConsent: use.filesConsentable ? { consent: chat.selection.trainingFiles === true } : null,
    note: use.consentable || use.filesConsentable ? notes.filter(Boolean).join(" ") : "",
  };
}

/** 札の下に出す、ファイル全体についての理由 (接続が受け取れない・数が多い)。 */
export function filesWarnings(chat) {
  const files = fileItems(chat.attachments);
  if (!files.length) return [];
  const tooMany = files.length > MAX_FILES_PER_MESSAGE
    ? t`You can attach up to ${MAX_FILES_PER_MESSAGE} files per message. Remove some.` : null;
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
  const via = el("span", { class: "small muted chat-attach-via", title: VIA_HOST_TITLE, hidden: true });
  const action = el("button", { type: "button", class: "btn btn-sm chat-attach-action", hidden: true });
  const remove = el("button", { type: "button", class: "chat-attach-remove", onclick: onRemove }, "×");
  const reason = el("span", { class: "error small chat-attach-reason", hidden: true });
  // 読み上げは状態、理由、ボタンの順。見た目では理由を下の行に置く (chat.css の order)。
  const node = el("span", { class: "chip chat-attach-chip chat-attach-file" },
    el("span", { class: "chat-attach-name" }, item.name),
    el("span", { class: "mono small muted" }, bytesLabel(item.size)),
    status, via, reason,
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
    const note = viaHostNote(upload.state, upload.viaHost);
    via.textContent = note;
    via.hidden = !note;
    reason.textContent = card.reason;
    reason.hidden = !card.reason;
    action.textContent = act === "retry" ? t("Retry") : t("Attach again");
    action.hidden = !act;
    action.setAttribute("aria-label", `${action.textContent}: ${item.name}`);
    // 押したボタンが消えるときは、同じ札の × にフォーカスを移す。
    if (focused && action.hidden) remove.focus();
    const running = upload.state.phase === PHASE.uploading || upload.state.phase === PHASE.delivering;
    remove.setAttribute("aria-label", running ? t`Cancel upload of ${item.name}` : t`Remove ${item.name}`);
    remove.setAttribute("title", running ? t("Cancel upload") : t("Remove"));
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
    return t`You can attach up to ${MAX_FILES_PER_MESSAGE} files per message.`;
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
  const node = el("div", { class: "sr-only chat-attach-live", role: "log", "aria-label": t("Upload progress") });
  const said = new WeakMap(); // upload → { step, reason }
  const line = (text) => {
    node.append(el("p", {}, text));
    while (node.children.length > 5) node.children[0].remove();
  };
  function say(upload, name, card) {
    const { phase, machine } = upload.state;
    const half = (card.progress ?? 0) >= 50 ? 1 : 0;
    const step = phase === PHASE.ready ? 4 : phase === PHASE.delivering ? 2 + half : half;
    const before = said.get(upload);
    const child = childName(machine) ?? t("the other machine");
    if (card.reason && card.reason !== before?.reason) line(`${name}: ${card.reason}`);
    if (before && step > before.step) {
      const done = childName(machine) ? t`sent to ${child}` : t("upload finished");
      line(`${name}: ${[null, t("50% uploaded"), t`sending to ${child}`, t`50% sent to ${child}`, done][step]}`);
    }
    said.set(upload, { step, reason: card.reason });
  }
  return { node, say };
}
