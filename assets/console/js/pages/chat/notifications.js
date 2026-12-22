// Thin adapter over browser Notification and document visibility so turn-store stays DOM-free and testable.

import { desktopToastEnabled, hasDesktopIpc, notifyMessage, postToDesktop } from "../../core/desktop-bridge.js";
import { chatHash } from "./helpers.js";

const READ_TURNS_STORAGE_KEY = "kotoyose.chat.readTurns";
const MAX_PERSISTED_READ_TURNS = 200;

let permissionRequested = false;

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
    if (permissionRequested) return;
    permissionRequested = true;
    const NotificationCtor = globalThis.Notification;
    if (typeof NotificationCtor !== "function") return;
    if (NotificationCtor.permission !== "default") return;
    try {
      const result = NotificationCtor.requestPermission?.();
      if (result && typeof result.catch === "function") result.catch(() => {});
    } catch {
      // Ignore environments where permission requests are unsupported or blocked.
    }
  },

  /**
   * Shows a notification. `options.kind` (approval, question, completed or failed), `options.conversationKey` and
   * `options.conversationTitle` are for the desktop app. Inside it, once it can show toasts, the browser's
   * `Notification` is not used (a second toast would appear), and `title` and `options.body` are not sent: they may
   * quote the conversation, so the app gets the fixed text of the kind, the conversation's title and the conversation
   * to open when the toast is pressed. Without a known `kind` the app cannot show it, so the browser's notification
   * is used as before.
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
    const NotificationCtor = globalThis.Notification;
    if (typeof NotificationCtor !== "function") return null;
    if (NotificationCtor.permission !== "granted") return null;
    const { onClick, ...nativeOptions } = rest;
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
    permissionRequested = false;
  },
};
