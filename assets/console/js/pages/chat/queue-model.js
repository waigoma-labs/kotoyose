// 追加メッセージのキュー (Host 側に保存) の画面用の純粋関数。DOM にも api にも触れない。

import { counted, locale, t } from "../../core/i18n.js";

/** 保留の理由 (`held.reason`) を、人が読める短い英語の句にする。 */
const HOLD_REASON_TEXT = Object.freeze({
  failed: t("the last turn failed"),
  stopped: t("the last turn was stopped"),
  timeout: t("the last turn timed out"),
  approval_denied: t("a tool approval was denied"),
  host_restart: t("the Host restarted"),
  usage_limit: t("a usage limit was reached"),
  start_failed: t("the messages could not be sent"),
  steer_unconfirmed: t("a mid-turn message may not have reached the agent"),
});

/** 渡るのを待っている途中指示 (steer) の行の見出し。 */
export const STEER_HEADING = t("Steered — applies after the current step");

/** 途中指示が通信の失敗 (応答が来ない) のときの文。送り直せば、同じ値で二重には渡らない。 */
export const STEER_NETWORK_TEXT = t("Delivery not confirmed; send again to retry");

const PREVIEW_LIMIT = 80;

/**
 * 積めない理由 (空なら積める)。実行中は、積めないときでも Stop で止められなければならないので、ボタンはこの理由があると
 * Stop のまま (title に理由を出す)。
 */
export function queueBlockedReason({
  forking = false, deleting = false, loading = false, forkOnSend = false, forkBlocked = null,
  selectionReason = "", noModel = false, imageUnsupported = false, filesBlocked = "",
}) {
  if (forking) return t("a new conversation is starting");
  if (deleting) return t("this conversation is being deleted");
  if (loading) return t("the model selection is still loading");
  if (forkOnSend) return t("the model or place was changed, so the next send starts a new conversation");
  if (typeof forkBlocked === "string" && forkBlocked) return forkBlocked;
  if (selectionReason) return selectionReason;
  if (noModel) return t("no model is selected");
  if (imageUnsupported) return t("the selected model does not support images");
  return filesBlocked;
}

/**
 * 送信ボタンが何をするか。
 * - "send": 空いている。通常の送信。
 * - "queue": 実行中で、入力があり、積める。キューに積む。
 * - "stop": 実行中 (入力が空、または積めない)。止める。
 * - "stopping": 止めている最中。
 * 入力は本文か添付 (どちらも composer が送るもの)。
 */
export function sendAction({ streaming, stopping = false, hasContent, queueBlocked = "" }) {
  if (!streaming) return "send";
  if (stopping) return "stopping";
  return hasContent && !queueBlocked ? "queue" : "stop";
}

/** 送信ボタンが Stop に変わってから、submit による停止を受け付けない時間 (Send の二度押しで止めないため)。 */
const STOP_GUARD_MS = 1000;

/**
 * この会話のボタンが Stop になった時刻 `{ key, at }`。Stop のままなら前の値を返す。
 * `stopping` は起点を保つ: 停止に失敗して Stop に戻っても、すぐに押し直せる。
 */
export function stopShownSince(previous, { key, mode, now }) {
  const same = previous?.key === key ? previous : null;
  if (mode === "stopping") return same;
  return mode === "stop" ? same ?? { key, at: now } : null;
}

/** Stop に変わってからの ms。起点が分からなければ null。 */
export function stopElapsedMs(shown, { key, now }) {
  return shown && shown.key === key ? Math.floor(now - shown.at) : null;
}

/** 起点が分からない停止は止めない (停止は必ず効くようにする)。 */
export const stopTooSoon = (elapsedMs) => elapsedMs != null && elapsedMs < STOP_GUARD_MS;

/**
 * 送信ボタンの見た目と無効の判定。`blocked` は通常の送信が (Queue も) できないとき。
 * Stop は常に押せる。入力があるのに積めないときは、title にその理由を出す。
 */
export function sendButtonFace({
  action, blocked = false, forkOnSend = false, hasContent = false, queueBlocked = "", sendBlocked = "",
}) {
  switch (action) {
    case "stop":
      return {
        glyph: "■", label: t("Stop"), danger: true, disabled: false,
        title: hasContent && queueBlocked ? t`Stop (cannot queue: ${queueBlocked})` : t("Stop"),
      };
    case "stopping":
      return { glyph: "■", label: t("Stopping"), danger: true, disabled: true, title: t("Stopping") };
    case "queue":
      return { glyph: "↑", label: t("Queue"), danger: false, disabled: blocked, title: t("Queue") };
    default: {
      const label = forkOnSend ? t("Fork & send") : t("Send");
      const title = sendBlocked ? t`${label} (cannot send: ${sendBlocked})` : label;
      return { glyph: "↑", label, danger: false, disabled: blocked, title };
    }
  }
}

/** Enter でキューに積むか。実行中で、積める状態のときだけ。 */
export function enterQueues({ action, disabled }) {
  return action === "queue" && !disabled;
}

/**
 * 入力欄の文字から、積んだ部分だけを取り除く (積む間に打ち足した分は残す)。
 * 積んだ文字がそのまま見つかれば、その部分と前後の空白を詰める。見つからなければ (途中を直したなど) 触らない。
 */
export function removeSent(current, sent) {
  const text = String(current ?? "");
  const part = String(sent ?? "");
  if (!part || text === part) return part ? "" : text;
  const at = text.indexOf(part);
  if (at < 0) return text;
  const before = text.slice(0, at).trimEnd();
  const after = text.slice(at + part.length).trimStart();
  return before && after ? `${before}\n${after}` : before + after;
}

// ファイル添付は upload の入れ物が同じかで見る (同じ名前と大きさの別のファイルがある)。
const sameAttachment = (a, b) => (a.upload || b.upload
  ? a.upload === b.upload
  : a.kind === b.kind && a.name === b.name && a.size === b.size);

/** 積んだ会話の保存済みの下書きから、積んだ分 (本文と添付) を除く。何も残らなければ null。 */
export function draftWithoutSent(draft, sentText, sentAttachments) {
  if (!draft) return null;
  let remaining = [...(draft.attachments ?? [])];
  for (const sent of sentAttachments ?? []) {
    const at = remaining.findIndex((item) => sameAttachment(item, sent));
    if (at >= 0) remaining = remaining.filter((_, index) => index !== at);
  }
  const text = removeSent(draft.text ?? "", sentText);
  return text.trim() || remaining.length ? { ...draft, text, attachments: remaining } : null;
}

/** 積むときに渡す設定。通常の送信の `requestFields` (model・selection・cwd) に、承認を受ける印を足す。 */
export function queueSettings(fields) {
  return { model: fields.model, selection: fields.selection ?? null, cwd: fields.cwd ?? null, approvals: true };
}

/** 保留の理由の句。知らない理由は、そのまま出さず汎用の句にする。 */
export function holdReasonText(reason) {
  return HOLD_REASON_TEXT[reason] ?? t("sending paused");
}

/** 保留の帯の文言 (ボタンは含まない)。保留でなければ null。 */
export function holdBandText(held) {
  if (!held || typeof held !== "object") return null;
  return t`Queued messages are on hold (${holdReasonText(held.reason)})`;
}

/** 一覧の 1 行の表示値。本文は先頭だけ (改行は空白にする)。 */
export function itemView(item) {
  const flat = String(item?.text ?? "").replace(/\s+/g, " ").trim();
  const attachments = Number.isInteger(item?.attachments) ? item.attachments : 0;
  const images = Number.isInteger(item?.images) ? item.images : 0;
  const preview = flat.length > PREVIEW_LIMIT ? `${flat.slice(0, PREVIEW_LIMIT)}…` : flat;
  const counts = [
    attachments ? counted(attachments, "file") : null,
    images ? counted(images, "image") : null,
  ].filter(Boolean);
  return {
    id: item?.id,
    preview: preview || (counts.length ? t("(attachments only)") : t("(empty)")),
    full: String(item?.text ?? ""),
    counts: counts.join(" · "),
    edited: Boolean(item?.edited_at),
  };
}

/** 応答の `steers` (渡るとも渡らないとも決まっていない途中指示、送った順)。無い・形が違うものは捨てる。 */
function steerList(steers) {
  if (!Array.isArray(steers)) return [];
  return steers
    .filter((item) => typeof item?.id === "string" && item.id && typeof item.turn_id === "string" && item.turn_id)
    .map((item) => ({
      id: item.id, turn_id: item.turn_id, text: String(item.text ?? ""), withdrawable: item.withdrawable === true,
    }));
}

/** `GET` の応答を画面の状態にする。形が違えば空のキュー。 */
export function queueState(data) {
  const items = Array.isArray(data?.items) ? data.items : [];
  return {
    items,
    held: data?.held && typeof data.held === "object" ? data.held : null,
    idle: data?.idle !== false,
    steers: steerList(data?.steers),
    limit: data?.limit && typeof data.limit === "object" ? data.limit : null,
  };
}

export const EMPTY_QUEUE = Object.freeze({
  items: Object.freeze([]), held: null, idle: true, steers: Object.freeze([]), limit: null,
});

/** 見せるものがあるか。 */
export function queueVisible(state) {
  return state.items.length > 0 || Boolean(state.held) || state.steers.length > 0 || Boolean(state.limit);
}

/** "3:01 PM" today, "Dec 29, 3:01 AM" on another day. null when the time is missing or unreadable. */
function clock(at, now) {
  const date = new Date(at ?? NaN);
  if (Number.isNaN(date.getTime())) return null;
  const time = { hour: "numeric", minute: "2-digit" };
  return date.toDateString() === now.toDateString()
    ? date.toLocaleTimeString(locale, time)
    : date.toLocaleString(locale, { month: "short", day: "numeric", ...time });
}

/**
 * The line for a chat a usage limit stopped (`limit`: { state, resume_at, resets_at }) and the actions it offers.
 * null when nothing waits.
 */
export function limitBand(limit, now = new Date()) {
  if (!limit) return null;
  const reached = t("Usage limit reached.");
  if (limit.state === "waiting") {
    const at = clock(limit.resume_at, now);
    const text = limit.resets_at
      ? t`${reached} This chat continues by itself at ${at}.`
      : t`${reached} The reset time is unknown. Trying again at ${at}.`;
    return { text, actions: ["now", "cancel"] };
  }
  if (limit.state === "ask") {
    const at = clock(limit.resets_at, now);
    return at
      ? { text: t`${reached} It resets at ${at}. Continue this chat then?`, actions: ["wait", "now", "cancel"] }
      : { text: t`${reached} The reset time is unknown.`, actions: ["now", "cancel"] };
  }
  return { text: t`${reached} Checking when it resets…`, actions: ["cancel"] };
}

/** 履歴の先頭に出す印。turn の metadata `queued: N` から。無ければ null。 */
export function queuedDividerModel(source) {
  // 履歴の turn は metadata に、いま開いている turn の記録は `queued` に持つ。
  const count = source?.metadata?.queued ?? source?.queued;
  if (!Number.isInteger(count) || count < 1) return null;
  return { text: counted(count, "queued message"), tone: "neutral" };
}

/**
 * 途中指示 (`POST .../steer`) の応答を、画面の分岐にする。
 * - `steered`: 渡した。`steerId` は取り消しに使う値 (無ければ null)。入力欄は空にする。
 * - `queued`: 渡せずキューへ積んだ。`held` があれば保留 (自動では流さない)。`flushed` は積んだ直後に流れたか。
 * - `null`: 形の違う応答。何も決めず、キューを引き直すだけにする。
 */
export function steerOutcome(data) {
  if (data?.handled === "steered") {
    return { handled: "steered", steerId: typeof data.steer_id === "string" && data.steer_id ? data.steer_id : null };
  }
  if (data?.handled === "queued") {
    return {
      handled: "queued",
      held: typeof data.held === "string" && data.held ? data.held : null,
      flushed: data.flushed === true,
    };
  }
  return null;
}

/** 積めなかった理由 (API の `error.code`) を、画面に出す文にする。知らないものは null (サーバーの文をそのまま出す)。 */
export function queueErrorText(code) {
  switch (code) {
    case "queue_full": return t("The queue is full (20 messages).");
    case "queue_too_large": return t("The queued messages would exceed 8 MiB in total.");
    case "too_many_images": return t("The queued messages would contain more than 20 images.");
    default: return null;
  }
}

/** 途中指示の取り下げ (`DELETE .../steer/{id}`) が断られた理由を、画面に出す文にする。知らないものは null。 */
export function withdrawErrorText(code) {
  switch (code) {
    case "already_delivered": return t("Already sent to the agent, so it can no longer be changed.");
    case "unconfirmed": return t("Could not confirm the removal. It may still reach the agent.");
    default: return null;
  }
}
