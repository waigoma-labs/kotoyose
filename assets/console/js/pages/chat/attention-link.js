// Starts the attention feed: the Console reads what needs the owner from the Host (see core/attention.js) for the marks
// in the conversation list. Inside the desktop app's window it also passes the count on to the app.

import { api } from "../../core/api.js";
import { createAttentionWatcher } from "../../core/attention.js";
import { hasDesktopIpc, postToDesktop } from "../../core/desktop-bridge.js";
import { seenTracker } from "../../core/seen.js";
import { conversationMarks } from "./conversation-marks.js";
import { notifications } from "./notifications.js";
import { turnStore } from "./turn-store.js";

/**
 * `onConsole` gets, with each read, which Console the Host serves and which run of the Host answered; `onRunning` how
 * many chats are at work (0 once signed out). Returns the function that stops it.
 */
export function startAttentionFeed({
  hasApp = hasDesktopIpc,
  post = postToDesktop,
  onConsole = () => {},
  onRunning = () => {},
  setTimer,
  clearTimer,
} = {}) {
  const inApp = hasApp();
  const watcher = createAttentionWatcher({
    // A lapsed session must not send the page to the login screen from the background.
    fetchAttention: () => api.chatAttention({ redirectOnUnauthorized: false }),
    post: inApp ? post : () => {},
    onView: (view) => {
      onRunning(Number(view?.running) || 0);
      if (!view) return conversationMarks.clear();
      onConsole({ version: view.console, instance: view.instance });
      return conversationMarks.update(view);
    },
    isForeground: () => !notifications.isHidden(),
    visibleConversation: () => turnStore.visibleConversation(),
    markSeen: (key, id, options) => seenTracker.mark(key, id, options),
    shownPosition: (key) => turnStore.shownPosition(key),
    requestReload: (key) => turnStore.requestReload(key),
    ...(setTimer && { setTimer }),
    ...(clearTimer && { clearTimer }),
  });
  const stops = [
    // A toast the app could not show is shown here instead.
    ...(inApp ? [notifications.onFailedToast()] : []),
    // Coming back into view: settle what the open conversation shows, and refresh the count.
    notifications.onVisibilityChange(() => {
      watcher.recheck();
      if (!notifications.isHidden()) watcher.refresh();
    }),
    turnStore.onOpenConversation(() => watcher.recheck()),
    // A turn started waiting, went on or ended here: the Host's answer changed too.
    turnStore.onStatusChange(() => watcher.refreshSoon()),
    // A confirmed read position changes the Host's count: drop the mark now, and read the count again soon.
    seenTracker.onConfirmed((key, id) => {
      conversationMarks.settle(key, id);
      watcher.refreshSoon();
    }),
  ];
  watcher.start();
  return () => {
    watcher.stop();
    for (const stop of stops) stop();
  };
}
