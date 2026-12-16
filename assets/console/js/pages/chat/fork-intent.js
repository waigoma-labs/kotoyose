// A fork asked for on a conversation that is not open yet. Opening it redraws the whole Chat page, so the request
// waits here until the page has loaded that conversation's turns.

const EXPIRES_MS = 30_000;
let pending = null;

/** Remembers that `conversationKey` should be forked as soon as it has loaded. */
export function requestFork(conversationKey, now = Date.now()) {
  pending = { conversationKey, at: now };
}

/** True once for the conversation a fork was asked for; a request for another conversation or an old one is dropped. */
export function takeFork(conversationKey, now = Date.now()) {
  const wanted = pending;
  pending = null;
  return Boolean(wanted && wanted.conversationKey === conversationKey && now - wanted.at <= EXPIRES_MS);
}
