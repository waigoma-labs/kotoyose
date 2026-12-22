// The Console's side of the desktop app (kotoyose-desktop.exe). Inside its window the page can reach the app through
// `window.ipc.postMessage`; in an ordinary browser there is no `window.ipc` and everything here does nothing.
// The app accepts a fixed set of messages with fixed fields and rejects anything else, so the builders below produce
// exactly those shapes (see desktop-app/src/ipc.rs).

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
  approval: "Approval needed",
  question: "The agent has a question",
  completed: "Reply ready",
  failed: "Turn failed",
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
