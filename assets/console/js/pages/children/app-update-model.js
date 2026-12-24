// Child app updates: what a child's row says, and whether the host can ask for one (no DOM).

const PHASES = {
  requested: "Update requested",
  downloading: "Downloading",
  verifying: "Verifying",
  waiting: "Waiting for work to finish",
  deferred: "Restart needed on that machine",
  installing: "Installing",
  restarting: "Restarting",
  reconnecting: "Reconnecting",
};

const FAILURES = {
  download: "The host could not send the package.",
  disconnect: "The connection dropped before the update finished.",
  timeout: "The update stopped making progress.",
  verify: "The download did not match the published package.",
  storage: "The package could not be saved on that machine.",
  setup: "Installing failed. The previous build is still installed.",
  not_allowed: "The child does not allow updates from the host.",
  unsupported: "This installation cannot update itself.",
  no_offer: "The child did not have this package yet. Try again.",
  busy: "The child could not start the update. Try again.",
  invalid: "The child did not understand the request.",
  no_response: "The child did not answer the request.",
  did_not_return: "The child did not come back after the update.",
  old_build: "The child came back on the old build.",
};

const NOTES = {
  app_too_old: "This child app is too old to update from here. Update it once on that machine.",
  manual: "This installation is updated by hand on that machine.",
  no_package: "No update package is published for this platform.",
};

export const ALLOW_NOTE = "Turn on \"Let the Host update this app\" in the child's settings.";

const SKIPPED = {
  offline: "offline",
  not_allowed: "not allowed",
  up_to_date: "up to date",
  no_package: "no package",
  app_too_old: "app too old",
  manual: "updated by hand",
  updating: "already updating",
};

/** One row's update state: a chip, the download percent, the button label, a failure, and a short note. */
export function appUpdate(child) {
  const update = child.revoked ? null : child.update;
  const none = { chip: null, percent: null, action: null, failure: null, note: null };
  if (!update) return none;
  const { eligibility, phase, target } = update;
  const running = Object.hasOwn(PHASES, phase ?? "");
  let chip = null;
  if (running) {
    const label = phase === "downloading" && update.percent != null ? `${PHASES[phase]} ${update.percent}%` : PHASES[phase];
    chip = { tone: phase === "waiting" || phase === "deferred" ? "warning" : "ring-positive", label };
  } else if (phase === "updated") chip = { tone: "positive", label: `Updated to v${target}` };
  else if (phase === "failed") chip = { tone: "negative", label: "Update failed" };
  else if (eligibility === "up_to_date") chip = { tone: "positive", label: "Up to date" };
  return {
    chip,
    percent: phase === "downloading" ? update.percent ?? null : null,
    action: eligibility === "ready" && !running ? `Update to v${target}` : null,
    failure: phase === "failed" ? FAILURES[update.reason] || "The update did not finish." : null,
    note: NOTES[eligibility] || (update.allowed === false ? ALLOW_NOTE : null),
  };
}

/** Children "Update all" would ask right now. */
export function readyCount(children) {
  return children.filter((child) => !child.revoked && child.update?.eligibility === "ready").length;
}

/** Whether any child's update is moving, so the list is worth reading again. */
export function hasActiveUpdate(children) {
  return children.some((child) => {
    const phase = child.update?.phase;
    return phase !== "deferred" && Object.hasOwn(PHASES, phase ?? "");
  });
}

export const childCount = (count) => `${count} ${count === 1 ? "child" : "children"}`;

/** The line after "Update all": how many were asked, and why the others were not. */
export function applySummary({ requested = [], skipped = [] }) {
  const counts = new Map();
  for (const { reason } of skipped) counts.set(reason, (counts.get(reason) || 0) + 1);
  const rest = [...counts].map(([reason, count]) => `${count} ${SKIPPED[reason] || reason}`);
  const sent = `Update requested for ${childCount(requested.length)}.`;
  return rest.length ? `${sent} Skipped: ${rest.join(", ")}.` : sent;
}
