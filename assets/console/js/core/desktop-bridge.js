// The Console's side of the desktop app (kotoyose-desktop.exe). Inside its window the page can reach the app through
// `window.ipc.postMessage`; in an ordinary browser there is no `window.ipc` and everything here does nothing.
// The app accepts a fixed set of messages with fixed fields and rejects anything else, so the builders below produce
// exactly those shapes (see desktop-app/src/ipc.rs).

import { t } from "./i18n.js";

const MAX_COUNT = 1_000_000;
const MAX_KEY_BYTES = 512;
const MAX_TAG_BYTES = 128;
const MAX_TITLE_CHARS = 120;
const CONTROL = /[\u0000-\u001f\u007f-\u009f]/;
const CONTROLS = new RegExp(CONTROL, "g");

/** What a notification is about. The app shows it with a matching icon and sound. */
export const NOTIFY_KINDS = Object.freeze(["approval", "question", "completed", "failed"]);

/**
 * The fixed text of each kind. A desktop notification carries it and, when the conversation has one, the
 * conversation's title: never a prompt, a reply or a tool's title, which could otherwise show on a locked screen or
 * in a screen share.
 */
export const NOTIFY_TITLES = Object.freeze({
  approval: t("Approval needed"),
  question: t("The agent has a question"),
  completed: t("Reply ready"),
  failed: t("Turn failed"),
});

function desktopWindow() {
  return globalThis.window ?? null;
}

/** True inside the desktop app's window (the app injects `window.ipc`). */
export function hasDesktopIpc() {
  return typeof desktopWindow()?.ipc?.postMessage === "function";
}

/**
 * True when the app shows toasts itself. Until it can (`kotoyoseDesktop.toast`), the page keeps using the browser
 * `Notification`; once it can, notifications go to the app only, so they never show twice.
 */
export function desktopToastEnabled() {
  return hasDesktopIpc() && desktopWindow()?.kotoyoseDesktop?.toast === true;
}

/** Sends one message to the app. Returns false when there is no app or the call failed. */
export function postToDesktop(message) {
  if (!hasDesktopIpc()) return false;
  try {
    desktopWindow().ipc.postMessage(JSON.stringify(message));
    return true;
  } catch {
    return false;
  }
}

/** The app says here (`detail.reason`) that it could not show the Child. */
export const CHILD_FAILED_EVENT = "kotoyose:child-failed";

/** True in an app window that can switch to this computer's Child; browsers and older apps cannot. */
export function canOpenChild() {
  return hasDesktopIpc() && desktopWindow()?.kotoyoseDesktop?.child === true;
}

/** Asks the app to show the Child in this window, starting it when it is not running. */
export const openChild = () => postToDesktop({ type: "open_child" });

function clampCount(value) {
  const number = Number(value);
  if (!Number.isFinite(number) || number < 0) return 0;
  return Math.min(Math.trunc(number), MAX_COUNT);
}

/** The four counts the app accepts, or null when `raw` does not look like the Host's `counts`. */
export function normalizeCounts(raw) {
  if (!raw || typeof raw !== "object") return null;
  return {
    approvals: clampCount(raw.approvals),
    questions: clampCount(raw.questions),
    unread: clampCount(raw.unread),
    total: clampCount(raw.total),
  };
}

/** `{type: "attention", counts, new_items}`; `newItems` is how many items appeared since the last read. */
export function attentionMessage(counts, newItems = 0) {
  return { type: "attention", counts, new_items: clampCount(newItems) };
}

function validString(value, maxBytes) {
  return typeof value === "string" && value !== "" && !CONTROL.test(value)
    && new TextEncoder().encode(value).length <= maxBytes;
}

/**
 * `{type: "notify", ...}` for a toast of `kind`, or null when `kind` is unknown. The text is the fixed title of the
 * kind, an empty body and, when given, the conversation's title. A conversation key or tag the app would refuse (too
 * long, control characters) is left out instead of making the whole message fail.
 */
export function notifyMessage({ kind, conversationKey = null, conversationTitle = null, tag = null } = {}) {
  if (!NOTIFY_KINDS.includes(kind)) return null;
  const message = { type: "notify", kind, title: NOTIFY_TITLES[kind].slice(0, MAX_TITLE_CHARS), body: "" };
  if (validString(conversationKey, MAX_KEY_BYTES)) message.conversation_key = conversationKey;
  if (validString(tag, MAX_TAG_BYTES)) message.tag = tag;
  if (typeof conversationTitle === "string") {
    const title = Array.from(conversationTitle.replace(CONTROLS, " ").trim()).slice(0, MAX_TITLE_CHARS).join("");
    if (title) message.conversation_title = title;
  }
  return message;
}

// ---- Placing an attached file directly ----
// The app can copy a `File` into the inbox of the Child on this computer, so that it does not travel through the Host.
// The page hands over the `File` object and the upload's id, never a path (common.md, decision 6).

const PLACED_EVENT = "kotoyose:file-placed";
const PLACE_IDLE_MS = 5000;
const PLACE_REFUSALS = new Set(["not_here", "no_file", "unreadable", "disk", "busy", "cancelled", "failed"]);
const SHA256 = /^[0-9a-f]{64}$/i;

/** True in an app window that can take a `File` (`kotoyoseDesktop.files`); browsers and older apps cannot. */
export function canPlaceFiles() {
  return desktopWindow()?.kotoyoseDesktop?.files === true
    && typeof desktopWindow()?.chrome?.webview?.postMessageWithAdditionalObjects === "function";
}

const isCount = (value) => Number.isSafeInteger(value) && value >= 0;

/**
 * The `detail` of a `kotoyose:file-placed` event: `{id, copied, size}` (progress), `{id, ok: true, size, sha256}` or
 * `{id, ok: false, reason}`. Null for any other shape.
 */
export function placedDetail(detail) {
  if (!detail || typeof detail !== "object" || typeof detail.id !== "string") return null;
  const { id, ok, copied, size, sha256, reason } = detail;
  if (ok === true) return isCount(size) && typeof sha256 === "string" && SHA256.test(sha256) ? { id, ok, size, sha256 } : null;
  if (ok === false) return PLACE_REFUSALS.has(reason) ? { id, ok, reason } : null;
  return ok === undefined && isCount(copied) && isCount(size) && copied <= size ? { id, copied, size } : null;
}

/**
 * Asks the app to copy `file` for the upload `id` and waits for its answer. Resolves with `{size, sha256}`, or with
 * null when the file has to go through the Host: a refusal, no progress for 5 seconds, a size that is not the file's,
 * or `signal` aborted. Whenever the page gives up on a copy the app has not ended itself, the app is told to stop.
 * @param {{ signal: AbortSignal, wait: (ms: number, signal: AbortSignal) => Promise<void>,
 *   onProgress: (copied: number) => void }} options
 */
export function placeFile(id, file, { signal, wait, onProgress }) {
  return new Promise((resolve) => {
    const target = desktopWindow();
    let timer = null;
    let copied = -1;
    let settled = false;
    const finish = (result, stop = false) => {
      if (settled) return;
      settled = true;
      timer?.abort();
      target.removeEventListener(PLACED_EVENT, receive);
      signal.removeEventListener?.("abort", abort);
      if (stop) postToDesktop({ type: "place_file_cancel", id });
      resolve(result);
    };
    const abort = () => finish(null, true);
    const arm = () => {
      timer?.abort();
      const mine = timer = new AbortController();
      void wait(PLACE_IDLE_MS, mine.signal).then(() => { if (!mine.signal.aborted) finish(null, true); });
    };
    function receive(event) {
      const detail = placedDetail(event.detail);
      if (detail?.id !== id) return;
      if (detail.ok === false) finish(null);
      else if (detail.size !== file.size) finish(null, true);
      else if (detail.ok) finish({ size: detail.size, sha256: detail.sha256 });
      else if (detail.copied > copied) {
        copied = detail.copied;
        arm();
        onProgress(copied);
      }
    }
    target.addEventListener(PLACED_EVENT, receive);
    signal.addEventListener?.("abort", abort, { once: true });
    try {
      // A string, not an object: the app's other listener (wry's ipc) runs first and fails on anything else, and the
      // failure may keep the message from the listener that takes the file.
      target.chrome.webview.postMessageWithAdditionalObjects(JSON.stringify({ type: "place_file", id }), [file]);
    } catch {
      finish(null);
      return;
    }
    arm();
  });
}

// ---- Restarting after an update ----
// The app watches for a newer installed version of itself (desktop-app/src/update.rs). Older apps never say anything.

/** The app's word about a newer version (`detail`: see `updateDetail`). */
export const UPDATE_EVENT = "kotoyose:update";

/**
 * The `detail` of a `kotoyose:update` event, `{ready, check, failed}`, or null for any other shape. A number in `check`
 * asks the page to answer with `sendUpdateIdle` when nothing would be lost; `failed` says a restart did not happen.
 */
export function updateDetail(detail) {
  if (!detail || typeof detail !== "object" || typeof detail.ready !== "boolean") return null;
  const { ready, check, failed } = detail;
  return { ready, check: isCount(check) ? check : null, failed: failed === true };
}

/** Answers the app's question `check`: closing now would lose nothing. */
export const sendUpdateIdle = (check) => postToDesktop({ type: "update_idle", check });

/** Asks the app to restart into the new version. */
export const restartDesktop = () => postToDesktop({ type: "update_restart" });
