// チャットの下書き (新規チャットと既存の会話) を、画面を離れても残すためのメモリ上の置き場。
// 画像は base64 で大きいので sessionStorage には載せず、このタブの間だけ保持する。
// ファイル添付の札は、写しても同じ upload の入れ物を指す (進み具合はどの写しからも同じに見える)。

import { keepsUnsaved } from "../../core/unsaved.js";

const PLAIN_KEY = "new:";
const drafts = new Map();
let activeKey = PLAIN_KEY;

// 画面に無い会話の下書きも、窓を閉じると消える。
keepsUnsaved(() => [...drafts.values()].some((draft) => draft.text || draft.attachments.length));

/** 下書きの鍵。プロジェクトごとに別の下書きを持つ。 */
export function draftKey(project) {
  return PLAIN_KEY + (project || "");
}

/** 既存の会話の下書きの鍵。会話ごとに別の下書きを持つ。 */
export function conversationDraftKey(conversationKey) {
  return "conv:" + conversationKey;
}

/** 新規チャット画面を開き直したときに戻る下書きの鍵。 */
export function activeDraftKey() {
  return activeKey;
}

export function setActiveDraftKey(key) {
  activeKey = key || PLAIN_KEY;
}

function copyDraft({ text = "", attachments = [], selection = null, note = null }) {
  return {
    // 送れなかった送信を返した理由 (次に開いたときに 1 度出す)。
    ...(note ? { note } : {}),
    text,
    attachments: attachments.map((item) => ({ ...item })),
    selection: selection ? structuredClone(selection) : null,
  };
}

export function saveDraft(key, draft) {
  drafts.set(key, copyDraft(draft));
}

export function loadDraft(key) {
  const draft = drafts.get(key);
  return draft ? copyDraft(draft) : null;
}

export function clearDraft(key) {
  drafts.delete(key);
}

/** 保存した下書きのどれかが、この upload の札を持っているか (持っていれば、まだ使うので消さない)。 */
export function draftsHold(upload) {
  return [...drafts.values()].some((draft) => draft.attachments.some((item) => item.upload === upload));
}

/**
 * 送り終えた upload の札を、残った下書きから外す。`keep` の下書き (Fork の元の会話) は札を残し、
 * 送り先と切り離した写しを持たせる。
 */
export function dropFromDrafts(upload, keep = null) {
  for (const [key, draft] of drafts) {
    draft.attachments = key === keep
      ? draft.attachments.map((item) => (item.upload === upload ? { ...item, upload: { ...upload } } : item))
      : draft.attachments.filter((item) => item.upload !== upload);
  }
}

export function _resetForTest() {
  drafts.clear();
  activeKey = PLAIN_KEY;
}

const stable = (value) => JSON.stringify(value, (_key, item) => (
  item && typeof item === "object" && !Array.isArray(item)
    ? Object.fromEntries(Object.entries(item).sort(([a], [b]) => (a < b ? -1 : 1)))
    : item));

export const sameSelection = (a, b) => stable(a) === stable(b);

/** 文字も添付もなく、選択が新規チャットの既定のままなら空。 */
export function isEmptyDraft(draft, baseline) {
  return !draft.text && !draft.attachments.length && Boolean(baseline) && sameSelection(draft.selection, baseline);
}
