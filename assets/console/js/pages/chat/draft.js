import { errorLine } from "../../components/states.js";
import {
  activeDraftKey, clearDraft, conversationDraftKey, isEmptyDraft, loadDraft, sameSelection, saveDraft,
  setActiveDraftKey,
} from "./draft-store.js";
import { TURN_STATUS, isLiveTurnStatus, turnStore } from "./turn-store.js";
import { connectionsAt, validateSelection } from "./selection/selection-model.js";

/** 保存済みの選択が今のカタログでまだ使えるか。使えない項目は既定へ戻す。 */
export function validDraftSelection(saved, fallback, catalog) {
  if (!saved) return fallback;
  if (validateSelection(saved, catalog).length) return { ...fallback, project: saved.project ?? fallback.project };
  const keepsConnection = !saved.connection || connectionsAt(catalog, saved.model, saved.place).some(({ name }) => name === saved.connection);
  return keepsConnection ? saved : { ...saved, connection: null };
}

/**
 * チャットの下書きを保存し、開き直したときに戻す。新規チャットは文字・添付・選択、既存の会話は文字と添付
 * (選択は会話の側にある)。rewind 下書きは対象外。
 */
export function mountDraft(chat) {
  chat.draftKey = activeDraftKey();
  const isNewChat = () => !chat.conversationKey && !chat.rewindDraft && !chat.loadingSelection;

  const saveConversationDraft = () => {
    const key = conversationDraftKey(chat.conversationKey);
    if (!chat.textarea.value && !chat.attachments.length) clearDraft(key);
    else saveDraft(key, { text: chat.textarea.value, attachments: chat.attachments });
  };

  chat.saveDraft = () => {
    if (chat.conversationKey && !chat.rewindDraft) {
      saveConversationDraft();
      return;
    }
    if (!isNewChat()) return;
    const draft = { text: chat.textarea.value, attachments: chat.attachments, selection: chat.selection };
    if (isEmptyDraft(draft, chat.draftBaseline)) clearDraft(chat.draftKey);
    else saveDraft(chat.draftKey, draft);
  };

  chat.clearDraft = () => clearDraft(chat.draftKey);
  // 既存の会話から送ったら、その会話の下書きは役目を終える。
  chat.clearConversationDraft = () => {
    if (chat.conversationKey) clearDraft(conversationDraftKey(chat.conversationKey));
  };

  // 開いた会話の下書きを戻す。読み込み中に打った文字や添付は上書きしない。戻したら true。
  chat.restoreConversationDraft = () => {
    if (!chat.conversationKey) return false;
    const draft = loadDraft(conversationDraftKey(chat.conversationKey));
    if (!draft) return false;
    if (!chat.attachments.length) chat.attachments = draft.attachments;
    if (!chat.textarea.value) chat.textarea.value = draft.text;
    if (draft.note) chat.errorArea.replaceChildren(errorLine(draft.note));
    return true;
  };
  // 送信直前の下書き。新規チャットでなければ null。
  chat.snapshotDraft = () => (isNewChat() ? {
    key: chat.draftKey, text: chat.textarea.value, attachments: chat.attachments.slice(), selection: chat.selection,
  } : null);

  // 下書きがあればそれで画面を埋める。なければ false。
  chat.restoreDraft = (key) => {
    const draft = loadDraft(key);
    chat.draftKey = key;
    setActiveDraftKey(key);
    if (!draft) return false;
    const baseline = chat.draftBaseline;
    chat.selection = !draft.selection || sameSelection(draft.selection, baseline)
      ? chat.selection
      : validDraftSelection(draft.selection, chat.selection, chat.catalog);
    chat.defaultAliasProblem = null;
    // 読み込み中に打った文字や添付は上書きしない。
    if (!chat.attachments.length) chat.attachments = draft.attachments;
    if (!chat.textarea.value) chat.textarea.value = draft.text;
    return true;
  };

  chat.syncDraftView = () => {
    chat.fitTextarea();
    chat.renderAttachments();
    chat.syncSelectionRow();
    chat.syncSendButton();
  };
}

/**
 * 送信した下書きを、サーバーが受理した時点で消す。受理前に失敗したら元へ戻す。
 * 戻した下書きは、次に新規チャットを開いたときに復元される。
 */
export function watchSentDraft(snapshot, conversationKey) {
  let unsubscribe = () => {};
  const settled = (record) => {
    const accepted = Boolean(record?.turnId) || (record && !isLiveTurnStatus(record.status));
    if (!accepted) return;
    if (record.status === TURN_STATUS.FAILED && !record.turnId) saveDraft(snapshot.key, snapshot);
    else clearDraft(snapshot.key);
    unsubscribe();
  };
  unsubscribe = turnStore.subscribe(conversationKey, settled);
  settled(turnStore.get(conversationKey));
}
