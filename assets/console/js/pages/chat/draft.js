import {
  activeDraftKey, clearDraft, isEmptyDraft, loadDraft, sameSelection, saveDraft, setActiveDraftKey,
} from "./draft-store.js";
import { connectionsAt, SELECTION_MODE, validateSelection } from "./selection/selection-model.js";

/** 保存済みの選択が今のカタログでまだ使えるか。使えない項目は既定へ戻す。 */
export function validDraftSelection(saved, fallback, catalog) {
  if (!saved) return fallback;
  if (saved.mode === SELECTION_MODE.ALIAS && !catalog?.aliases?.some((alias) => alias.name === saved.alias)) return fallback;
  if (validateSelection(saved, catalog).length) return { ...fallback, project: saved.project ?? fallback.project };
  const keepsConnection = !saved.connection || connectionsAt(catalog, saved.model, saved.place).some(({ name }) => name === saved.connection);
  return keepsConnection ? saved : { ...saved, connection: null };
}

/**
 * 新規チャットの下書き (文字・添付・選択) を保存し、開き直したときに戻す。
 * 既存の会話と rewind 下書きは対象外。
 */
export function mountDraft(chat) {
  chat.draftKey = activeDraftKey();
  const isNewChat = () => !chat.conversationKey && !chat.rewindDraft && !chat.loadingSelection;

  chat.saveDraft = () => {
    if (!isNewChat()) return;
    const draft = { text: chat.textarea.value, attachments: chat.attachments, selection: chat.selection };
    if (isEmptyDraft(draft, chat.draftBaseline)) clearDraft(chat.draftKey);
    else saveDraft(chat.draftKey, draft);
  };

  chat.clearDraft = () => clearDraft(chat.draftKey);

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
    chat.attachments = draft.attachments;
    chat.textarea.value = draft.text;
    return true;
  };

  chat.syncDraftView = () => {
    chat.fitTextarea();
    chat.renderAttachments();
    chat.syncSelectionRow();
    chat.syncSendButton();
  };
}
