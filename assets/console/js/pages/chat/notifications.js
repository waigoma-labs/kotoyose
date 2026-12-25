// Thin adapter over browser Notification and document visibility so turn-store stays DOM-free and testable.

import {
  desktopToastEnabled, hasDesktopIpc, NOTIFY_KINDS, NOTIFY_TITLES, notifyMessage, postToDesktop,
} from "../../core/desktop-bridge.js";
import { pushShowsHere } from "../../core/push.js";
import { chatHash } from "./helpers.js";

const READ_TURNS_STORAGE_KEY = "kotoyose.chat.readTurns";
const MAX_PERSISTED_READ_TURNS = 200;
const MAX_REMEMBERED_FAILED_TOASTS = 100;

/** The one permission prompt of this page, once asked. */
let permissionRequest = null;
/** Ids of the app's failed toasts already shown here. */
const shownFailedToasts = new Set();

/** Asks for permission to notify, once per page; every caller waits for the same answer. */
function askPermission(NotificationCtor) {
  if (!permissionRequest) {
    try {
      permissionRequest = Promise.resolve(NotificationCtor.requestPermission?.()).catch(() => {});
    } catch {
      // Ignore environments where permission requests are unsupported or blocked.
      permissionRequest = Promise.resolve();
    }
  }
  return permissionRequest;
}

function createNotification(NotificationCtor, title, options) {
  const { onClick, ...nativeOptions } = options;
  try {
    const notification = new NotificationCtor(title, nativeOptions);
    if (typeof onClick === "function") {
      notification.onclick = () => {
        try { globalThis.window?.focus?.(); } catch {}
        onClick();
        try { notification.close?.(); } catch {}
      };
    }
    return notification;
  } catch {
    return null;
  }
}

/**
 * Shows the browser's notification when permitted. In the desktop app the page may not have asked yet (it leaves
 * notifications to the app while the app can show them), so there it asks and shows once allowed.
 */
function showInBrowser(title, options) {
  const NotificationCtor = globalThis.Notification;
  if (typeof NotificationCtor !== "function") return null;
  if (NotificationCtor.permission === "granted") return createNotification(NotificationCtor, title, options);
  if (NotificationCtor.permission === "default" && hasDesktopIpc()) {
    void askPermission(NotificationCtor).then(() => {
      if (NotificationCtor.permission === "granted") createNotification(NotificationCtor, title, options);
    });
  }
  return null;
}

function readPersistedTurnIds() {
  try {
    const raw = globalThis.sessionStorage?.getItem(READ_TURNS_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((id) => typeof id === "string" && id.length > 0) : [];
  } catch {
    return [];
  }
}

function writePersistedTurnIds(ids) {
  try {
    globalThis.sessionStorage?.setItem(READ_TURNS_STORAGE_KEY, JSON.stringify(ids));
  } catch {
    // プライベートモードや容量超過時は無視する。
  }
}

export const notifications = {
  /** Whether the window is out of view. */
  isHidden() {
    const doc = globalThis.document;
    if (doc?.hidden) return true;
    // In the desktop app `document.hidden` can stay false while the window is behind another one, so there the
    // focus decides too. A browser tab keeps its own rule.
    return hasDesktopIpc() && doc?.hasFocus?.() === false;
  },

  /** 既読化した turnId を sessionStorage に永続化し、リロード時の誤 Unread を防ぐ。 */
  markTurnRead(turnId) {
    if (typeof turnId !== "string" || !turnId) return;
    const ids = readPersistedTurnIds().filter((id) => id !== turnId);
    ids.push(turnId);
    if (ids.length > MAX_PERSISTED_READ_TURNS) {
      ids.splice(0, ids.length - MAX_PERSISTED_READ_TURNS);
    }
    writePersistedTurnIds(ids);
  },

  /** 指定 turnId がリロード前に既読化済みかを返す。 */
  isTurnRead(turnId) {
    if (typeof turnId !== "string" || !turnId) return false;
    return readPersistedTurnIds().includes(turnId);
  },

  navigateToChat(conversationKey) {
    if (globalThis.location && conversationKey) {
      globalThis.location.hash = chatHash(conversationKey);
    }
  },

  requestPermissionOnce() {
    // The desktop app shows toasts itself; the browser's permission prompt would only get in the way.
    if (desktopToastEnabled()) return;
    const NotificationCtor = globalThis.Notification;
    if (typeof NotificationCtor !== "function") return;
    if (NotificationCtor.permission !== "default") return;
    void askPermission(NotificationCtor);
  },

  /**
   * Shows a notification. `options.kind` (approval, question, completed or failed), `options.conversationKey` and
   * `options.conversationTitle` are for the desktop app. Inside it, once it can show toasts, the browser's
   * `Notification` is not used (a second toast would appear), and `title` and `options.body` are not sent: they may
   * quote the conversation, so the app gets the fixed text of the kind, the conversation's title and the conversation
   * to open when the toast is pressed. Without a known `kind` the app cannot show it, so the browser's notification
   * is used as before. A device that receives Web Push gets nothing from the page: the push would be a second one.
   */
  show(title, options = {}) {
    const { kind, conversationKey, conversationTitle, ...rest } = options || {};
    if (desktopToastEnabled()) {
      // A caller that names no (known) kind cannot be shown by the app: it falls back to the browser's notification.
      const message = notifyMessage({ kind, conversationKey, conversationTitle, tag: rest.tag });
      if (message) {
        postToDesktop(message);
        return null;
      }
    }
    if (pushShowsHere()) return null;
    return showInBrowser(title, rest);
  },

  /**
   * Shows a notification the app could not show as a toast (`{id, kind, conversation_title, conversation_key, tag}`),
   * with the same text the toast would have had. Each id is shown once.
   */
  showFailedToast(failed) {
    if (!failed || !NOTIFY_KINDS.includes(failed.kind) || shownFailedToasts.has(failed.id)) return;
    shownFailedToasts.add(failed.id);
    if (shownFailedToasts.size > MAX_REMEMBERED_FAILED_TOASTS) {
      shownFailedToasts.delete(shownFailedToasts.values().next().value);
    }
    const text = (value) => (typeof value === "string" && value ? value : null);
    const key = text(failed.conversation_key);
    const tag = text(failed.tag);
    showInBrowser(NOTIFY_TITLES[failed.kind], {
      body: text(failed.conversation_title) ?? "",
      ...(tag && { tag }),
      ...(key && { onClick: () => this.navigateToChat(key) }),
    });
  },

  /** Listens for the app handing back a toast it could not show. Returns the function that stops it. */
  onFailedToast() {
    const win = globalThis.window;
    if (typeof win?.addEventListener !== "function") return () => {};
    const handler = (event) => this.showFailedToast(event?.detail);
    win.addEventListener("kotoyose:toast-failed", handler);
    return () => win.removeEventListener?.("kotoyose:toast-failed", handler);
  },

  /** Calls `handler` when the window may have come into or gone out of view (`isHidden` says which). */
  onVisibilityChange(handler) {
    const doc = globalThis.document;
    if (!doc || typeof doc.addEventListener !== "function") return () => {};
    doc.addEventListener("visibilitychange", handler);
    // The desktop app's window can come back to the front without a visibility change.
    const win = hasDesktopIpc() ? globalThis.window : null;
    win?.addEventListener?.("focus", handler);
    return () => {
      doc.removeEventListener?.("visibilitychange", handler);
      win?.removeEventListener?.("focus", handler);
    };
  },

  _resetForTest() {
    permissionRequest = null;
    shownFailedToasts.clear();
  },
};
