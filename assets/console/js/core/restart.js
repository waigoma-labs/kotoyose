// Tells when the Host has restarted. `/health` answers without a session, which a restart can end.

const INTERVAL_MS = 1000;

export const differs = (before, after) => Boolean(before && after && before !== after);

/** The running Host (`version`, `instance`), or null while it does not answer. */
export async function readHealth(signal) {
  try {
    const response = await fetch("/health", { cache: "no-store", credentials: "omit", signal });
    return response.ok ? (await response.json?.()) ?? {} : null;
  } catch {
    return null;
  }
}

/** Resolves true once a Host other than `previous` answers, or false when `signal` stops the wait. */
export async function waitForRestart(previous, signal) {
  let failed = false;
  while (!signal.aborted) {
    const health = await readHealth(signal);
    if (signal.aborted) break;
    // A quick restart can fall between two probes, so a new process id counts too.
    if (health && (failed || differs(previous?.version, health.version) || differs(previous?.instance, health.instance))) return true;
    failed ||= !health;
    await new Promise((resolve) => { setTimeout(resolve, INTERVAL_MS); });
  }
  return false;
}

/** Load the page again once the Host is back. Leaving the page (`node` is gone) ends the wait. */
export async function reloadAfterRestart(node, before) {
  const stop = new AbortController();
  const watch = setInterval(() => { if (!node.isConnected) stop.abort(); }, 500);
  const restarted = await waitForRestart(before, stop.signal);
  clearInterval(watch);
  if (restarted) location.reload();
}
