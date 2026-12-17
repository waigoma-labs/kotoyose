// チャットの下書き (新規チャットと既存の会話) を、画面を離れても残すためのメモリ上の置き場。
// 画像は base64 で大きいので sessionStorage には載せず、このタブの間だけ保持する。

const PLAIN_KEY = "new:";
const drafts = new Map();
let activeKey = PLAIN_KEY;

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

function copyDraft({ text = "", attachments = [], selection = null }) {
  return {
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
