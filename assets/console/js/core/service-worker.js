// Registers the Console's service worker (pwa/sw.js), which home screen installs and Web Push build on.
// Browsers only offer it in a secure context (HTTPS or localhost). The desktop app has its own notifications.

import { hasDesktopIpc } from "./desktop-bridge.js";

const URL_PATH = "/admin/sw.js";
const SCOPE = "/admin/";

/** The registration, or null when this window gets none. Never rejects: the Console works without it. */
export async function registerServiceWorker(env = globalThis) {
  try {
    if (!env.isSecureContext || hasDesktopIpc()) return null;
    const container = env.navigator?.serviceWorker;
    if (!container) return null;
    return await container.register(URL_PATH, { scope: SCOPE, updateViaCache: "none" });
  } catch {
    return null;
  }
}

/**
 * Follows the service worker when a notification is pressed: it asks for the conversation's hash, so the open page
 * moves there without being loaded again (what is being typed stays, and unsaved edits are asked about).
 */
export function listenForNotificationClicks(env = globalThis) {
  try {
    const container = env.navigator?.serviceWorker;
    if (!container) return;
    container.addEventListener("message", ({ data }) => {
      if (data?.type !== "kotoyose:open" || typeof data.hash !== "string" || !data.hash.startsWith("#/")) return;
      env.location.hash = data.hash;
    });
    // Messages sent before this listener was added wait until asked for.
    container.startMessages?.();
  } catch {
    // Blocked storage can make the property itself throw.
  }
}
