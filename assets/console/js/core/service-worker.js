// Registers the Console's service worker (pwa/sw.js), which home screen installs, Web Push and a quick opening build on.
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

const JUST_OPENED_MS = 20_000;

/**
 * The page opened with the program kept on the device and the Host has a newer one, now kept too: load that, while the
 * window has just opened and nothing is typed. Later, the notice of an updated Console offers it (console-update.js).
 */
export function listenForNewProgram({ unsaved, reload = () => globalThis.location.reload(), env = globalThis, now = () => performance.now() }) {
  try {
    env.navigator?.serviceWorker?.addEventListener("message", ({ data }) => {
      if (data?.type === "kotoyose:program" && now() < JUST_OPENED_MS && !unsaved()) reload();
    });
  } catch {
    // Blocked storage can make the property itself throw.
  }
}

/** Forgets the kept program, so that the next load asks the Host. */
export async function forgetProgram(env = globalThis) {
  try {
    await env.caches?.delete("kotoyose-shell");
  } catch {
    // Nothing is kept where storage is blocked.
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
