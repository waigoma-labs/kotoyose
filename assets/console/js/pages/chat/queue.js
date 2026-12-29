// 実行中に積んだ追加メッセージの一覧 (入力欄の上) と、積む操作、Host との同期。
// 本体は Host の DB にあり、画面は見せて操作するだけ。
// - 実行中の送信は、まず turn に途中で渡す (steer)。渡せない (委譲の子・turn の id が無い・添付あり) ときはキューに積む。
// - 渡した文は、モデルに届くまで一覧の先頭の行に残る。取り下げに対応する driver の行は、取り消しと編集ができる。
// - 会話が切り替わったあとに古い応答が混ざらないよう、要求ごとに番号を振り、会話の鍵と番号が今のものと一致する応答だけを使う。
// - 周期の同期で画面を壊さない: 変わった行だけを差し替え、編集中の行 (日本語入力の変換中かもしれない) は作り直さない。

import { newRequestId } from "./helpers.js";
import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { errorLine } from "../../components/states.js";
import { composeOutgoingContent } from "./attachments.js";
import { fileIds, fileItems, isHistoryRefusal, isRefusal, UNCONFIRMED_TEXT } from "./file-attachment-model.js";
import { currentTarget, noteHistoryRefusal } from "./file-attachments.js";
import { composerShowing, confirmReceipt, markSent } from "./file-send.js";
import { verifyUpload } from "./file-uploads.js";
import { loadSendKey } from "./chat-preferences.js";
import { conversationMarks } from "./conversation-marks.js";
import { conversationDraftKey, clearDraft, loadDraft, saveDraft } from "./draft-store.js";
import { shouldSubmitOnEnter, softKeyboardVisible } from "./enter-policy.js";
import { requestFields } from "./selection/selection-model.js";
import { turnStore } from "./turn-store.js";
import {
  EMPTY_QUEUE, draftWithoutSent, holdBandText, itemView, limitBand, queueErrorText, queueSettings, queueState, queueVisible,
  STEER_HEADING, STEER_NETWORK_TEXT, removeSent, steerOutcome, withdrawErrorText,
} from "./queue-model.js";

const GONE_BEFORE_EDIT = t("This message was sent or removed before your edit.");
// 空のキューに残った知らせを消すまでの同期の回数 (エラーは次の同期、知らせは読む間を置く)。
const CLEAR_AFTER = { error: 1, notice: 3 };
// 途中指示が「委譲の子の turn」などで渡せず、キューへ回すことを表す (`submit` の内側だけで使う)。
const NOT_STEERABLE = Symbol("not_steerable");
// 取り下げの応答が無いときに、同じ DELETE を送り直す回数と間隔 (Host は同じ取り下げに同じ結果を返す)。
const WITHDRAW_RETRIES = 2;
const WITHDRAW_RETRY_MS = 1000;
// 送り直しても、取り下がったかが分からなかったことを表す。
const NO_ANSWER = Symbol("no_answer");
// 取り下げの応答を待っている途中指示の id。画面を開き直しても二重に送らないように、画面の外に持つ。
const withdrawing = new Set();

function failureText(err) {
  return queueErrorText(err?.data?.error?.code) ?? err?.message ?? t("Request failed");
}

/** 取り下げを送る。応答が無ければ間を空けて送り直し、それでも無ければ `NO_ANSWER`。Host の断りは投げる。 */
async function requestWithdraw(turnId, steerId) {
  for (let attempt = 0; ; attempt += 1) {
    try {
      return await api.withdrawSteer(turnId, steerId);
    } catch (err) {
      // status があるのは Host の返事。無い (0、または本文の途中で切れた) のは通信の失敗。
      // ただし送り直しへの 404 (turn がもう無い) や 5xx では、先の 1 回で取り下がったかが分からないままなので、応答なしに含める。
      if (err?.status) {
        if (attempt > 0 && err.status !== 409) return NO_ANSWER;
        throw err;
      }
      if (attempt >= WITHDRAW_RETRIES) return NO_ANSWER;
      await new Promise((resolve) => setTimeout(resolve, WITHDRAW_RETRY_MS));
    }
  }
}

/** 取り下げた文を書きかけの前に置く (改行でつなぐ)。 */
function beforeDraft(text, draft) {
  return draft.trim() ? `${text}\n${draft}` : text;
}

/** 取り下げた文を、その会話の入力欄に戻す。画面に無ければ、その会話の下書きへ入れる。 */
function restoreWithdrawn(conversationKey, text) {
  const target = composerShowing(conversationKey);
  if (target) {
    target.textarea.value = beforeDraft(text, target.textarea.value);
    target.fitTextarea?.();
    target.syncSendButton();
    target.saveDraft?.();
    target.textarea.focus?.();
    return;
  }
  const stored = conversationDraftKey(conversationKey);
  const draft = loadDraft(stored) ?? { text: "", attachments: [] };
  saveDraft(stored, { ...draft, text: beforeDraft(text, draft.text ?? "") });
}

/**
 * @returns {{ node: HTMLElement, follow: Function, sync: Function, submit: Function, cleanup: Function,
 *   showWithdrawal: Function }}
 * `follow` は送信ボタンの更新のたびに呼ぶ (会話の切り替えと、turn の終わりを見つける)。
 * `sync` は Host から引き直す。`submit` は入力欄の中身を積む (積めたら true)。`cleanup` は画面を閉じるときに呼ぶ。
 * `showWithdrawal` は取り下げの結果を受ける (送った画面とは別の、開き直した画面のこともある)。
 */
export function mountQueue(chat) {
  let key = null;
  let state = EMPTY_QUEUE;
  let stateSig = "";
  let epoch = 0;
  let seq = 0;
  let wasStreaming = false;
  let editing = null; // { id, node, field, text }
  let pending = false;
  let message = null; // { text, kind: "error" | "notice", age }
  let unwatch = null; // 開いている会話の live のイベントの購読を外す
  let seenSteerEvent = null;
  // 一覧に出たことのある途中指示の id。渡ったあとに遅れて届いた POST の応答で、行を作り直さない。
  const knownSteers = new Set();
  // 送信の待ち中の会話の鍵。会話ごとに持つので、前の会話の待ちが別の会話の送信を止めない。
  const sending = new Set();
  // 途中指示の再送に使う値。同じ turn へ同じ文を送り直すときだけ同じ値を使う (成功か、文や turn が変わったら捨てる)。
  // 鍵は turn の id なので、会話が変われば別の値になる。
  let steerRetry = null; // { turnId, text, requestId }
  const rows = new Map(); // id → { sig, node, edit, remove }
  const steerRows = new Map(); // steer の id → { sig, node, edit, remove }

  const button = (label, className, onClick) => el("button", { type: "button", class: className, onclick: onClick }, label);

  const holdText = el("span", { class: "chat-queue-hold-text" });
  const sendNowButton = button(t("Send now"), "btn btn-sm", () => void sendNow());
  const discardButton = button(t("Discard all"), "btn btn-sm btn-quiet-danger", () => void discardAll());
  // 読み上げの対象は、保留の帯とエラーの行だけ。一覧の行は周期ごとに入れ替わらず、読み上げない。
  const hold = el("div", { class: "chat-queue-hold", hidden: true, "aria-live": "polite" },
    holdText, el("span", { class: "chat-queue-actions" }, sendNowButton, discardButton));
  // A chat a usage limit stopped: when it goes on, and what the user can do about it.
  const limitText = el("span", { class: "chat-queue-hold-text" });
  const limitButtons = {
    wait: button(t("Continue then"), "btn btn-sm", () => void actOnLimit("wait")),
    now: button(t("Resume now"), "btn btn-sm", () => void actOnLimit("now")),
    cancel: button(t("Cancel"), "btn btn-sm", () => void actOnLimit("cancel")),
  };
  const limitActions = el("span", { class: "chat-queue-actions" });
  let limitShown = "";
  const limit = el("div", { class: "chat-queue-limit", hidden: true, "aria-live": "polite" },
    limitText, limitActions);
  const lead = el("div", { class: "chat-queue-lead", hidden: true }, t("Queued"));
  // turn に渡して、まだモデルに届いていない文。キューの件数・保留・並びには入らない。
  const steeredLead = el("div", { class: "chat-queue-lead chat-queue-steered", hidden: true }, STEER_HEADING);
  const steeredList = el("ul", { class: "chat-queue-list", "aria-label": t("Steered messages") });
  const list = el("ul", { class: "chat-queue-list", "aria-label": t("Queued messages") });
  const notice = el("div", { class: "chat-queue-message" });
  const node = el("div", { class: "chat-queue", hidden: true }, limit, hold, steeredLead, steeredList, lead, list, notice);

  // ---- 行 ----

  function viewRow(item) {
    const view = itemView(item);
    const sig = JSON.stringify([view.preview, view.counts, view.full]);
    const cached = rows.get(view.id);
    if (cached && cached.sig === sig && !cached.editing) return cached;
    const edit = button(t("Edit"), "btn btn-sm btn-quiet", () => startEditing(item));
    edit.setAttribute("aria-label", t`Edit queued message: ${view.preview}`);
    const remove = button(t("Delete"), "btn btn-sm btn-quiet-danger", () => void run(() => api.deleteQueuedMessage(key, view.id)));
    remove.setAttribute("aria-label", t`Delete queued message: ${view.preview}`);
    const entry = {
      sig, edit, remove, editing: false,
      node: el("li", { class: "chat-queue-row" },
        el("span", { class: "chat-queue-text", title: view.full }, view.preview),
        view.counts ? el("span", { class: "chat-queue-counts mono small muted" }, view.counts) : null,
        el("span", { class: "chat-queue-actions" }, edit, remove)),
    };
    rows.set(view.id, entry);
    return entry;
  }

  function steerRow(item) {
    const { preview, full } = itemView(item);
    const sig = JSON.stringify([item.turn_id, preview, full, item.withdrawable]);
    const cached = steerRows.get(item.id);
    if (cached && cached.sig === sig) return cached;
    const entry = { sig, edit: null, remove: null, node: null };
    let actions = null;
    if (item.withdrawable) {
      entry.edit = button(t("Edit"), "btn btn-sm btn-quiet", () => void withdraw(item, { edit: true }));
      entry.edit.setAttribute("aria-label", t`Edit steered message: ${preview}`);
      entry.remove = button(t("Remove"), "btn btn-sm btn-quiet-danger", () => void withdraw(item, { edit: false }));
      entry.remove.setAttribute("aria-label", t`Remove steered message: ${preview}`);
      actions = el("span", { class: "chat-queue-actions" }, entry.edit, entry.remove);
    }
    entry.node = el("li", { class: "chat-queue-row" },
      el("span", { class: "chat-queue-text", title: full }, preview), actions);
    steerRows.set(item.id, entry);
    return entry;
  }

  function editRow(id) {
    const cached = rows.get(id);
    if (cached?.editing) return cached;
    const field = el("textarea", { class: "input chat-queue-edit", rows: 2, "aria-label": t("Edit queued message") });
    field.value = editing.text;
    field.addEventListener("input", () => { editing.text = field.value; });
    field.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        stopEditing();
      } else if (shouldSubmitOnEnter(event, { sendKey: loadSendKey(), softKeyboard: softKeyboardVisible(globalThis) })) {
        // 入力欄の送信キーと同じキーで確定する。
        event.preventDefault();
        void saveEdit(id);
      }
    });
    const save = button(t("Save"), "btn btn-sm btn-primary", () => void saveEdit(id));
    const cancel = button(t("Cancel"), "btn btn-sm btn-quiet", stopEditing);
    const entry = {
      sig: "editing", editing: true, field, save, cancel,
      node: el("li", { class: "chat-queue-row is-editing", "data-editing": true }, field, el("span", { class: "chat-queue-actions" }, save, cancel)),
    };
    rows.set(id, entry);
    return entry;
  }

  /** 並びが同じなら何も触らず、違う所だけ挿入・削除する (残る行は DOM から外れず、フォーカスと変換中の文字が切れない)。 */
  function reconcileRows(list, desired) {
    const keep = new Set(desired);
    for (const child of [...list.children]) if (!keep.has(child)) child.remove();
    desired.forEach((row, index) => {
      if (list.children[index] === row) return;
      const at = list.children[index];
      if (at) at.before(row);
      else list.append(row);
    });
  }

  // ---- 表示 ----

  function setMessage(text, kind = "error") {
    if (!text) {
      if (!message) return;
      message = null;
    } else if (message?.text === text && message.kind === kind) {
      return;
    } else {
      message = { text, kind, age: 0 };
    }
    // エラーは role="alert" の行 (読み上げる)。知らせは静かな 1 行。
    notice.replaceChildren(...(message
      ? [message.kind === "error" ? errorLine(message.text) : el("p", { class: "chat-queue-note small muted", role: "status" }, message.text)]
      : []));
    notice.hidden = !message;
    render();
  }

  function syncControls() {
    const running = Boolean(chat.isStreaming?.());
    // 実行中は流せない (Host も 409 を返す)。
    sendNowButton.disabled = pending || !state.items.length || !state.idle || running;
    discardButton.disabled = pending;
    for (const item of Object.values(limitButtons)) item.disabled = pending || running;
    for (const row of rows.values()) {
      if (row.edit) row.edit.disabled = pending;
      if (row.remove) row.remove.disabled = pending;
      if (row.save) row.save.disabled = pending;
    }
    for (const [id, row] of steerRows) {
      if (row.edit) row.edit.disabled = withdrawing.has(id);
      if (row.remove) row.remove.disabled = withdrawing.has(id);
    }
  }

  function render() {
    const limited = limitBand(state.limit);
    limit.hidden = !limited;
    // Written only when it changed, so a button keeps its focus and nothing is read out twice.
    const shown = limited ? limited.text : "";
    if (shown !== limitShown) {
      limitShown = shown;
      limitText.textContent = shown;
      limitActions.replaceChildren(...(limited?.actions ?? []).map((action) => limitButtons[action]));
    }
    const band = holdBandText(state.held);
    // 同じ文は書き直さない (読み上げの繰り返しを避ける)。
    if (band !== null && holdText.textContent !== band) holdText.textContent = band;
    // 途中指示だけのときは、キュー用の帯とボタンを出さない。
    // 積んだ文が無い会話の利用制限は、上の帯だけで伝わる。
    hold.hidden = band === null || (!state.items.length && (state.steers.length > 0 || Boolean(limited)));
    const waiting = new Set(state.steers.map((item) => item.id));
    for (const id of [...steerRows.keys()]) if (!waiting.has(id)) steerRows.delete(id);
    reconcileRows(steeredList, state.steers.map((item) => steerRow(item).node));
    steeredLead.hidden = !state.steers.length;
    const live = new Set(state.items.map((item) => item.id));
    for (const id of [...rows.keys()]) if (!live.has(id)) rows.delete(id);
    reconcileRows(list, state.items.map((item) => (editing?.id === item.id ? editRow(item.id) : viewRow(item)).node));
    lead.hidden = !state.items.length;
    notice.hidden = !message;
    node.hidden = !(queueVisible(state) || message);
    syncControls();
  }

  function focusEdit(id) {
    rows.get(id)?.edit?.focus?.();
  }

  function startEditing(item) {
    const previous = editing?.id;
    editing = { id: item.id, text: String(item.text ?? "") };
    setMessage("");
    if (previous !== undefined) rows.delete(previous);
    rows.delete(item.id);
    render();
    rows.get(item.id)?.field?.focus?.();
  }

  function stopEditing() {
    if (!editing) return;
    const { id } = editing;
    editing = null;
    rows.delete(id);
    render();
    focusEdit(id);
  }

  const signature = (next) => JSON.stringify([next.items, next.held, next.idle, next.steers, next.limit]);

  /** Host の状態を取り込む。`own` は自分の操作の結果。`tick` は周期の同期 (残った知らせの寿命を数える)。 */
  function apply(data, own, tick = true) {
    const next = queueState(data);
    const sig = signature(next);
    const changed = sig !== stateSig;
    stateSig = sig;
    state = next;
    if (key) conversationMarks.setLimit(key, next.limit);
    for (const item of next.steers) knownSteers.add(item.id);
    // 積んだ文が、会話のファイルへの同意が無いと断られて戻った: 帯に同意を出す。
    if (changed && isHistoryRefusal(next.held?.reason)) {
      noteHistoryRefusal(chat, next.held.reason);
      chat.syncSendButton();
    }
    if (own && editing && !state.items.some((item) => item.id === editing.id)) {
      rows.delete(editing.id);
      editing = null;
    }
    let redraw = changed || own;
    if (!own) {
      if (tick && message) message.age += 1;
      // 空のキューに残ったエラーや知らせは、次の同期で消す。
      if (message && !queueVisible(state) && message.age >= CLEAR_AFTER[message.kind]) {
        message = null;
        notice.replaceChildren();
        redraw = true;
      }
      if (editing && !state.items.some((item) => item.id === editing.id)) {
        // 編集の途中で、その文は流れた (消えた)。
        rows.delete(editing.id);
        editing = null;
        setMessage(GONE_BEFORE_EDIT, "notice");
      }
      // 画面は実行中と思っていないのに Host は turn を動かしている (Host がキューを流した): 新しい turn を拾う。
      if (!state.idle && !chat.isStreaming?.()) void turnStore.syncActiveTurns();
    }
    if (redraw) render();
    else syncControls();
  }

  /** 途中指示の行を、応答で分かった分だけ先に書き換える。取得中の古い GET の応答は使わない。 */
  function setSteers(steers) {
    seq += 1;
    state = { ...state, steers };
    stateSig = signature(state);
    render();
  }

  async function sync({ tick = true } = {}) {
    const asked = chat.conversationKey;
    if (!asked) return;
    // 会話が移ったのに `follow` がまだなら、そちらが切り替えて引き直す。
    if (key !== asked) {
      follow();
      return;
    }
    const mine = ++seq;
    try {
      const data = await api.chatQueue(asked);
      if (mine !== seq || !chat.isAlive() || chat.conversationKey !== asked || key !== asked) return;
      apply(data, false, tick);
    } catch {
      // 一時的な失敗は次の周期まで今の表示を保つ。
    }
  }

  /** 途中指示が渡った (live の `user_steer`): 周期の同期を待たずに、残っている行を引き直す。 */
  function onLiveRecord(record) {
    const event = record?.events?.at(-1);
    if (event?.kind !== "user_steer" || event === seenSteerEvent || !chat.isAlive()) return;
    seenSteerEvent = event;
    void sync({ tick: false });
  }

  function watchLive() {
    unwatch?.();
    seenSteerEvent = null;
    unwatch = key && chat.isAlive() ? turnStore.subscribe(key, onLiveRecord) : null;
  }

  /** まだ渡っていない途中指示を取り下げる。`edit` なら、取り下げた文を入力欄に戻す。 */
  async function withdraw(item, { edit }) {
    const { id } = item;
    if (withdrawing.has(id)) return;
    const asked = key;
    withdrawing.add(id);
    setMessage("");
    syncControls();
    let data = null;
    let error = null;
    try {
      data = await requestWithdraw(item.turn_id, id);
    } catch (err) {
      error = err;
    } finally {
      withdrawing.delete(id);
    }
    // 会話やページを移っていても戻す。取り下がった文は Host に残らない。応答が無いときは取り下がったか分からないので、
    // 手元の本文を戻す (消えるより、重なるほうがよい)。
    if (edit && !error) restoreWithdrawn(asked, data?.text ?? item.text);
    composerShowing(asked)?.queue.showWithdrawal(asked, id, { error, unanswered: data === NO_ANSWER });
  }

  /** 取り下げの結果を一覧に反映する。 */
  function showWithdrawal(conversationKey, id, { error, unanswered }) {
    if (!chat.isAlive() || key !== conversationKey) return;
    if (!error && !unanswered) {
      setSteers(state.steers.filter((other) => other.id !== id));
      return;
    }
    // 404 は turn がもう終わっている。一覧を引き直すだけにする。
    if (error?.status !== 404) {
      setMessage(unanswered
        ? withdrawErrorText("unconfirmed")
        : withdrawErrorText(error.data?.error?.code) ?? failureText(error));
      // 引き直しの応答で消えないよう、数え始めを 1 つ遅らせる。
      if (message) message.age = -1;
    }
    syncControls();
    void sync();
  }

  /** 操作を 1 つずつ流す。応答の `queue` で表示を置き換える。 */
  async function run(action) {
    if (pending || !key) return null;
    const asked = key;
    const mine = epoch;
    pending = true;
    setMessage("");
    syncControls();
    try {
      const data = await action();
      if (mine !== epoch || !chat.isAlive()) return data;
      // 取得中の古い GET の応答より、この結果を優先する。
      seq += 1;
      if (data?.queue) apply(data.queue, true);
      return data;
    } catch (err) {
      if (mine === epoch && chat.isAlive()) {
        setMessage(failureText(err));
        // 引き直しの応答で消えないよう、数え始めを 1 つ遅らせる。
        if (message) message.age = -1;
        // 他の端末で変わっていたかもしれない。引き直す。
        void sync();
      }
      return null;
    } finally {
      // 会話が移っていたら、`follow` がすでに戻している (新しい会話の操作中の印を消さない)。
      if (mine === epoch) {
        pending = false;
        if (chat.isAlive() && chat.conversationKey === asked) syncControls();
      }
    }
  }

  async function saveEdit(id) {
    if (!editing || editing.id !== id) return;
    const text = editing.text;
    const data = await run(() => api.editQueuedMessage(key, id, text));
    if (data && editing?.id === id) stopEditing();
  }

  async function sendNow() {
    const asked = key;
    const data = await run(() => api.sendQueueNow(asked));
    if (data?.started && chat.isAlive() && chat.conversationKey === asked) {
      await turnStore.syncActiveTurns();
      chat.syncSendButton?.();
    }
    // 帯が消えたら、押したボタンのフォーカスは入力欄へ。
    if (hold.hidden) chat.textarea?.focus?.();
  }

  async function actOnLimit(action) {
    const asked = key;
    const data = await run(() => api.actOnChatLimit(asked, action));
    if (data && action === "now" && chat.isAlive() && chat.conversationKey === asked) {
      await turnStore.syncActiveTurns();
      chat.syncSendButton?.();
    }
    if (limit.hidden) chat.textarea?.focus?.();
  }

  async function discardAll() {
    await run(() => api.clearChatQueue(key));
    if (hold.hidden) chat.textarea?.focus?.();
  }

  function follow() {
    const next = chat.conversationKey ?? null;
    const streaming = Boolean(chat.isStreaming?.());
    if (next !== key) {
      // 別の会話へ移った: 前の会話の行・編集・応答を捨てる。
      key = next;
      epoch += 1;
      seq += 1;
      state = EMPTY_QUEUE;
      stateSig = "";
      editing = null;
      pending = false;
      message = null;
      knownSteers.clear();
      notice.replaceChildren();
      rows.clear();
      steerRows.clear();
      watchLive();
      render();
      wasStreaming = streaming;
      if (key) void sync();
      return;
    }
    syncControls();
    // turn が終わった: 保留や、流れた結果を引き直す。
    if (wasStreaming && !streaming && key) void sync();
    wasStreaming = streaming;
  }

  /** 積んだ会話を離れていたとき、その会話の保存済みの下書きから積んだ分だけを除く。 */
  function trimStoredDraft(asked, sentText, sentAttachments) {
    const stored = conversationDraftKey(asked);
    const rest = draftWithoutSent(loadDraft(stored), sentText, sentAttachments);
    if (rest) saveDraft(stored, rest);
    else clearDraft(stored);
  }

  /** 送った分 (本文と添付) を入力欄から外す。待つ間に会話が移っていたら、その会話の保存済みの下書きから外す。 */
  function clearSent(asked, draft, attachments) {
    if (chat.conversationKey !== asked) {
      trimStoredDraft(asked, draft, attachments);
      return;
    }
    chat.attachments = chat.attachments.filter((item) => !attachments.includes(item)
      && !(item.upload && attachments.some((sent) => sent.upload === item.upload)));
    // 待つ間に打ち足していたら、その分は残す。
    chat.textarea.value = removeSent(chat.textarea.value, draft);
    chat.fitTextarea?.();
    chat.renderAttachments();
    chat.saveDraft?.();
  }

  /** 会話はもう空いている (画面の更新が遅れていた)。積まずに通常の送信にする。 */
  async function idleFallback(asked) {
    await turnStore.syncActiveTurns();
    if (!chat.isAlive() || chat.conversationKey !== asked) return;
    if (chat.isStreaming?.()) {
      chat.errorArea.replaceChildren(errorLine(t("The turn has just finished. Send again in a moment.")));
    } else {
      void chat.submitMessage();
    }
  }

  /** 同じ turn へ同じ文を送り直すときは同じ値を使う (Host は同じ値に同じ結果を返すので二重に渡らない)。 */
  function steerRequestId(turnId, text) {
    if (steerRetry?.turnId !== turnId || steerRetry.text !== text) {
      steerRetry = { turnId, text, requestId: newRequestId() };
    }
    return steerRetry.requestId;
  }

  /**
   * 実行中の turn へ途中指示を渡す。結果が `steered` / `queued` なら true。委譲の子などで渡せないときは `NOT_STEERABLE`
   * (呼び出し側がキューへ回す)。それ以外の失敗は false で、入力欄はそのまま残す (同じ値で送り直せる)。
   */
  async function steer(asked, turnId, draft, attachments, content, settings) {
    const requestId = steerRequestId(turnId, content);
    let data;
    try {
      data = await api.steerChatTurn(turnId, { text: content, request_id: requestId, settings });
    } catch (err) {
      const code = err?.data?.error?.code;
      // 渡せない turn (委譲の子) や、もう無い turn (404) は、キューへ回す (そこで空いていれば通常の送信になる)。
      if (err?.status === 404 || (err?.status === 409 && code === "not_steerable")) {
        steerRetry = null;
        return NOT_STEERABLE;
      }
      if (err?.status === 409 && code === "idle") {
        steerRetry = null;
        await idleFallback(asked);
        return false;
      }
      if (chat.isAlive() && chat.conversationKey === asked) {
        chat.errorArea.replaceChildren(errorLine(err?.status === 0 ? STEER_NETWORK_TEXT : failureText(err)));
      }
      return false;
    }
    steerRetry = null;
    if (!chat.isAlive()) return true;
    clearSent(asked, draft, attachments);
    if (chat.conversationKey !== asked) return true;
    const outcome = steerOutcome(data);
    if (outcome?.handled === "steered") {
      setMessage("");
      const { steerId } = outcome;
      if (steerId && !knownSteers.has(steerId)) {
        knownSteers.add(steerId);
        // 同期を待たない仮の行。取り下げられるかは応答に無いので、引き直すまでボタンは付けない。
        setSteers([...state.steers, { id: steerId, turn_id: turnId, text: content, withdrawable: false }]);
      }
      void sync({ tick: false });
    } else {
      // 渡せずキューへ積まれた。一覧が正なので引き直す (保留なら帯が出る)。
      setMessage("");
      void sync();
      if (outcome?.flushed) void turnStore.syncActiveTurns();
    }
    chat.syncSendButton();
    return true;
  }

  /** 入力欄の中身を、実行中の会話のキューに積む。積めたら、積んだ分を入力欄から除く。 */
  async function enqueue(asked, draft, attachments, content, settings) {
    const { selection } = chat;
    const { machine } = currentTarget(chat);
    const known = new Set([...(chat.turns ?? []).map((turn) => turn.id), turnStore.get(asked)?.interactionId]);
    try {
      const data = await api.enqueueChatMessage(asked, content, settings, fileIds(attachments));
      markSent(attachments);
      if (!chat.isAlive()) return true;
      clearSent(asked, draft, attachments);
      if (chat.conversationKey !== asked) return true;
      seq += 1;
      setMessage("");
      apply(data.queue, true);
      chat.syncSendButton();
      // 積んだ直後に Host が流していたなら、新しい turn を拾う。
      if (data.flushed) void turnStore.syncActiveTurns();
      return true;
    } catch (err) {
      // ファイル付きで応答だけが無いときは、二重に積まないよう Host を確かめてから決める。
      let unconfirmed = false;
      if (fileItems(attachments).length && !isRefusal(err?.status, err?.data)) {
        const outcome = await confirmReceipt(asked, fileIds(attachments), known, { queue: true });
        if (outcome === "received") {
          markSent(attachments);
          if (chat.isAlive()) {
            clearSent(asked, draft, attachments);
            if (chat.conversationKey === asked) void sync();
          }
          return true;
        }
        unconfirmed = outcome === "unknown";
      }
      if (!chat.isAlive() || chat.conversationKey !== asked) return false;
      if (err?.status === 409 && err?.data?.error?.code === "idle") {
        await idleFallback(asked);
        return false;
      }
      chat.errorArea.replaceChildren(errorLine(unconfirmed ? UNCONFIRMED_TEXT : failureText(err)));
      noteHistoryRefusal(chat, failureText(err));
      chat.syncSendButton();
      if (err?.status === 422 && machine === null) {
        for (const item of fileItems(attachments)) item.refusal = { message: failureText(err), selection };
        chat.renderAttachments();
      }
      // 札は入力欄に残る。Host から消えていたものは「添付し直し」にする。
      for (const item of attachments) if (item.upload) void verifyUpload(item.upload);
      return false;
    }
  }

  /**
   * 入力欄の中身 (composer が送る形) を送る。実行中なら、まず turn に途中で渡す (steer)。渡せなければキューに積む。
   * 送れたら、送った分を入力欄から除く。
   */
  async function submit() {
    const asked = chat.conversationKey;
    if (!asked || sending.has(asked)) return false;
    const rawText = chat.textarea.value.trim();
    const attachments = chat.attachments.slice();
    if (!rawText && !attachments.length) return false;
    if (chat.filesBlocked?.()) return false;
    sending.add(asked);
    // 待つ間は送信ボタンを止める (二重に押せないように)。
    chat.syncSendButton?.();
    const draft = chat.textarea.value;
    const content = composeOutgoingContent(rawText, attachments);
    const settings = queueSettings(requestFields(chat.selection, chat.catalog));
    chat.errorArea.replaceChildren();
    try {
      // 途中指示は本文の文字だけを運ぶ。添付 (テキストの添付も含む) があるときは積む。turn の id が分からないときも積む。
      const turnId = attachments.length === 0 && chat.isStreaming?.() ? turnStore.get(asked)?.turnId ?? null : null;
      if (turnId) {
        const result = await steer(asked, turnId, draft, attachments, content, settings);
        if (result !== NOT_STEERABLE) return result;
      }
      return await enqueue(asked, draft, attachments, content, settings);
    } finally {
      sending.delete(asked);
      if (chat.isAlive()) chat.syncSendButton?.();
    }
  }

  function cleanup() {
    unwatch?.();
    unwatch = null;
  }

  return {
    node, follow, sync, submit, cleanup, showWithdrawal, isSending: () => sending.has(chat.conversationKey),
    isEmpty: () => !state.items.length && !state.steers.length,
  };
}
