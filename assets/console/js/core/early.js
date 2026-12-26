// The reads that index.html starts before this program is loaded, so that a slow line carries both at once.
// index.html fills `globalThis.kotoyoseEarly` with `{ at, reads: { [path]: Promise<Response> } }`; each is used once.

const FRESH_MS = 20_000;
const LIST_KEY = "kotoyose.listPath";

/** The answer already on its way for `path`, or null. */
export function takeEarly(path, env = globalThis, now = Date.now()) {
  const early = env.kotoyoseEarly;
  const read = early?.reads?.[path];
  if (!read) return null;
  delete early.reads[path];
  return now - early.at < FRESH_MS ? read : null;
}

/** Notes how the conversation list was asked for (its filters), for index.html to ask the same the next time. */
export function rememberListPath(path) {
  try {
    if (localStorage.getItem(LIST_KEY) !== path) localStorage.setItem(LIST_KEY, path);
  } catch {
    // Blocked storage: the list is read a little later.
  }
}
