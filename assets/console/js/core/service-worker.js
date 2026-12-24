// Registers the Console's service worker (pwa/sw.js), which home screen installs and later Web Push build on.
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
