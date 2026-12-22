// The Chat address that was open last, so coming back to Chat shows the same conversation (or the new chat being written).
// Per tab in sessionStorage. localStorage keeps the newest one for the desktop app, which always starts at `#/chat`.

const KEY = "kotoyose.chat.lastHash";
const NEW_CHAT = "#/chat";

const isChatHash = (hash) => /^#\/chat(?:\/|$)/.test(hash);

function read(name) {
  try {
    const hash = globalThis[name]?.getItem(KEY);
    return typeof hash === "string" && isChatHash(hash) ? hash : null;
  } catch {
    return null;
  }
}

/** Note the Chat address now shown; addresses of other pages are ignored. One-time options (`?fork=1`) are dropped. */
export function rememberChat(hash) {
  const address = String(hash ?? "").split("?")[0];
  if (!isChatHash(address)) return;
  for (const name of ["sessionStorage", "localStorage"]) {
    try {
      globalThis[name]?.setItem(KEY, address);
    } catch {
      // Storage can be unavailable (private mode / quota): Chat then opens as a new chat.
    }
  }
}

/** Where a link back to Chat goes in this tab. */
export function lastChatHash() {
  return read("sessionStorage") ?? NEW_CHAT;
}

/** Where a desktop window that has just started at `#/chat` should go: the conversation shown when it was closed. */
export function startupChatHash() {
  return read("sessionStorage") ?? read("localStorage") ?? NEW_CHAT;
}
