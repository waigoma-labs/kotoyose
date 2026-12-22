// Starts the desktop app's attention feed: inside the app window only, the Console reads the Host's count of what
// needs the owner and passes it on (see core/attention.js). In an ordinary browser this does nothing.

import { api } from "../../core/api.js";
import { createAttentionWatcher } from "../../core/attention.js";
import { hasDesktopIpc, postToDesktop } from "../../core/desktop-bridge.js";
import { seenTracker } from "../../core/seen.js";
import { notifications } from "./notifications.js";
import { turnStore } from "./turn-store.js";

/** Returns the function that stops it. */
export function startDesktopAttention({
  hasApp = hasDesktopIpc,
  post = postToDesktop,
  setTimer,
  clearTimer,
} = {}) {
  if (!hasApp()) return () => {};
  const watcher = createAttentionWatcher({
    // A lapsed session must not send the page to the login screen from the background.
    fetchAttention: () => api.chatAttention({ redirectOnUnauthorized: false }),
    post,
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
    notifications.onFailedToast(),
    // Coming back into view: settle what the open conversation shows, and refresh the count.
    notifications.onVisibilityChange(() => {
      watcher.recheck();
      if (!notifications.isHidden()) watcher.refresh();
    }),
    turnStore.onOpenConversation(() => watcher.recheck()),
    // A confirmed read position changes the Host's count: read it again soon.
    seenTracker.onConfirmed(() => watcher.refreshSoon()),
  ];
  watcher.start();
  return () => {
    watcher.stop();
    for (const stop of stops) stop();
  };
}
