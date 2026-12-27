// 送ったあとの見届け。ファイルを付けた送信と、rewind / Fork の送信が対象で、受け付けられたら確定し、
// 届かなければ送った分を元の 1 か所へ戻す。応答だけが失われたときは Host の記録を確かめてから決める (二重に送らせない)。
// ファイルの無い普通の送信には触れない。

import { api } from "../../core/api.js";
import { t } from "../../core/i18n.js";
import { keepsUnsaved } from "../../core/unsaved.js";
import { errorLine } from "../../components/states.js";
import { conversationDraftKey, dropFromDrafts, loadDraft, saveDraft } from "./draft-store.js";
import { fileIds, fileItems, isRefusal, mergeReturned, turnCarries, UNCONFIRMED_TEXT } from "./file-attachment-model.js";
import { noteHistoryRefusal } from "./file-attachments.js";
import { verifyUpload } from "./file-uploads.js";
import { turnStore } from "./turn-store.js";
import { isLiveTurnStatus } from "./turn-status.js";

const PROBE_DELAYS_MS = [1000, 2000, 4000];
const PROBE_TURNS = 5;
const delayed = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

let openComposer = null;
const confirming = new Set();
let sleep = delayed;

// 届いたかを確かめている送信は、届いていなければ入力欄へ戻す。
keepsUnsaved(() => confirming.size > 0);

/** 画面に出ている入力欄。送れなかった添付を戻す先にする。戻り値で外す。 */
export function registerComposer(chat) {
  openComposer = chat;
  return () => {
    if (openComposer === chat) openComposer = null;
  };
}

/** 前の送信が届いたかを確かめている会話か (確かめ終わるまで Send を止める)。 */
export const isConfirming = (key) => confirming.has(key);

/**
 * 送信かキューが受け付けた: 以後は Host の持ち物なので取り消さず、下書きに残った写しも外す。
 * `keep` の下書き (Fork の元の会話) の札は残す。
 */
export function markSent(attachments, { keep = null } = {}) {
  for (const { upload } of fileItems(attachments)) {
    upload.sent = true;
    dropFromDrafts(upload, keep);
  }
}

/**
 * 送った分が Host に届いたかを、実行中の turn・会話の記録 (`queue` ならキューも) で確かめる。
 * 「届いていない」は、どれも読めて 2 回続けて見つからないときだけ言う。
 * @param {Set<number>} known 送る前から知っている turn の番号
 * @param {{ queue?: boolean, fresh?: boolean }} [options] `fresh` はこの送信で作る会話 (turn があれば、それが送った分)
 * @returns {Promise<"received"|"missing"|"unknown">}
 */
export async function confirmReceipt(key, ids, known, { queue = false, fresh = false } = {}) {
  let clean = 0;
  for (const delay of PROBE_DELAYS_MS) {
    await sleep(delay);
    try {
      const [live, detail, queued] = await Promise.all([
        api.chatTurns(), api.sessionDetail(key, { limit: PROBE_TURNS }), queue ? api.chatQueue(key) : null,
      ]);
      const inQueue = queued?.items?.some((item) => ids.some((id) => item.settings?.files?.includes(id)));
      if (inQueue || detail?.turns?.some((turn) => fresh || turnCarries(turn, ids))) return "received";
      // 記録にまだ出ていない turn が動いている間は、どちらとも言えない。
      const unexplained = live?.turns?.some((turn) => turn.conversation_key === key
        && isLiveTurnStatus(turn.status) && !known.has(turn.interaction_id));
      clean = unexplained ? 0 : clean + 1;
      if (clean === 2) return "missing";
    } catch {
      clean = 0;
    }
  }
  return "unknown";
}

/** その会話を出している入力欄 (無ければ null)。 */
export function composerShowing(key) {
  const chat = openComposer;
  return chat && chat.isAlive?.() !== false && chat.conversationKey === key && !chat.rewindDraft ? chat : null;
}

/** その新規チャットの下書きを出している入力欄 (無ければ null)。 */
function showingNewChat(draftKey) {
  const chat = openComposer;
  return chat && chat.isAlive?.() !== false && !chat.conversationKey && !chat.rewindDraft && !chat.loadingSelection
    && chat.draftKey === draftKey ? chat : null;
}

/**
 * 入力欄 (画面に無ければ下書き) の今の中身の前に、送れなかった分を戻す。
 * `note` は札に断り書きを持てない (ファイルが無い) ときの理由。
 */
function putBack(draftKey, chat, content, selection, note) {
  if (chat) {
    const merged = mergeReturned({ text: chat.textarea.value, attachments: chat.attachments }, content);
    chat.attachments = merged.attachments;
    chat.textarea.value = merged.text;
    chat.fitTextarea?.();
    chat.renderAttachments();
    chat.syncSendButton();
    chat.saveDraft?.();
    if (note) chat.errorArea.replaceChildren(errorLine(note));
    return;
  }
  const stored = loadDraft(draftKey) ?? { text: "", attachments: [], selection };
  saveDraft(draftKey, { ...stored, ...mergeReturned(stored, content), ...(note ? { note } : {}) });
}

/** 別の会話へ分かれる送信 (rewind / Fork) を元の会話へ返すときの断り書き。 */
const branchedNotice = (reason) => t`${reason} This was meant for a new conversation branched from this one. Check before sending it here.`;

/**
 * 届かなかった (または届いたか分からない) 送信を戻す。戻す先は 1 か所だけ。
 * rewind / Fork は送る前の状態へ戻し、戻せなければ元の会話へ返す (文脈の無い送信にしない)。
 */
function giveBack(send, { error, status = null, unconfirmed = false }) {
  const { key, from, selection } = send;
  const reason = unconfirmed ? UNCONFIRMED_TEXT : t`Not sent: ${error}`;
  // 送り先の機械が画面で分からないと札は変化しないので、Host の断りを札にも出す。
  const refusal = status === 422 && send.machine === null ? { message: error, selection } : undefined;
  const content = (notice) => ({
    text: send.text,
    attachments: send.attachments.map((item) => (item.kind === "file" ? { ...item, refusal, notice } : item)),
  });
  const bare = !fileItems(send.attachments).length;
  if (from.source) {
    const chat = composerShowing(key);
    if (chat && !chat.loadingSelection && !chat.isStreaming?.()) {
      noteHistoryRefusal(chat, error, from.source);
      turnStore.forget(key);
      from.reopen(chat, mergeReturned({ text: chat.textarea.value, attachments: chat.attachments }, content(reason)));
      if (bare) chat.errorArea.replaceChildren(errorLine(reason));
    } else {
      const notice = branchedNotice(reason);
      putBack(conversationDraftKey(from.source), composerShowing(from.source), content(notice), selection, bare ? notice : undefined);
    }
  } else {
    const notice = unconfirmed ? reason : undefined;
    if (from.draftKey) {
      putBack(from.draftKey, composerShowing(key) ?? showingNewChat(from.draftKey), content(notice), selection);
    } else {
      putBack(conversationDraftKey(key), composerShowing(key), content(notice), selection);
    }
  }
  for (const { upload } of fileItems(send.attachments)) void verifyUpload(upload);
}

function accept({ attachments, from }) {
  markSent(attachments, { keep: from.source ? conversationDraftKey(from.source) : null });
}

async function confirmSend(send, ids, error) {
  confirming.add(send.key);
  openComposer?.syncSendButton?.();
  const outcome = await confirmReceipt(send.key, ids, send.known, { fresh: Boolean(send.from.source) });
  confirming.delete(send.key);
  if (outcome === "received") {
    accept(send);
    // 失敗の記録を捨てて、Host にある turn を拾い直す。
    turnStore.forget(send.key);
    await turnStore.syncActiveTurns();
    turnStore.requestReload(send.key);
    void openComposer?.loadSessions?.();
  } else {
    giveBack(send, { error, unconfirmed: outcome === "unknown" });
  }
  openComposer?.syncSendButton?.();
}

/**
 * 送った turn を見届ける (ファイルが無く、rewind / Fork でもない送信は、何もしない)。
 * @param {object} send
 * @param {string} send.key 送った先の会話
 * @param {string} send.text 打った本文
 * @param {object[]} send.attachments 送った添付
 * @param {Set<number>} send.known 送る前から知っている turn の番号
 * @param {object} send.selection 送ったときの選択
 * @param {string|null} send.machine 送り先の機械 (画面で分からなければ null)
 * @param {object} send.from 戻し方。`source` と `reopen(chat, content)` (rewind / Fork)、`draftKey` (新規チャット)、
 *   どちらも無ければ `key` の会話
 */
export function watchSend(send) {
  if (!fileItems(send.attachments).length && !send.from.source) return;
  const ids = fileIds(send.attachments);
  let done = false;
  let unsubscribe = () => {};
  const settled = (record) => {
    if (done || !record || (!record.turnId && isLiveTurnStatus(record.status))) return;
    done = true;
    unsubscribe();
    // 受け付ける前の失敗は turn の id が無い。
    if (record.turnId || !record.error) accept(send);
    else if (isRefusal(record.errorStatus, record.errorData)) {
      giveBack(send, { error: record.error, status: record.errorStatus });
    } else void confirmSend(send, ids, record.error);
  };
  unsubscribe = turnStore.subscribe(send.key, settled);
  settled(turnStore.get(send.key));
}

export function _resetForTest({ sleep: replacement = delayed } = {}) {
  openComposer = null;
  confirming.clear();
  sleep = replacement;
}
