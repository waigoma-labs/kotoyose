// Child app updates: what a child's row says, and whether the host can ask for one (no DOM).

import { counted, t } from "../../core/i18n.js";

const PHASES = {
  requested: t("Update requested"),
  downloading: t("Downloading"),
  verifying: t("Verifying"),
  waiting: t("Waiting for work to finish"),
  deferred: t("Restart needed on that machine"),
  installing: t("Installing"),
  restarting: t("Restarting"),
  reconnecting: t("Reconnecting"),
};

const FAILURES = {
  download: t("The host could not send the package."),
  disconnect: t("The connection dropped before the update finished."),
  timeout: t("The update stopped making progress."),
  verify: t("The download did not match the published package."),
  storage: t("The package could not be saved on that machine."),
  setup: t("Installing failed. The previous build is still installed."),
  not_allowed: t("The child does not allow updates from the host."),
  unsupported: t("This installation cannot update itself."),
  no_offer: t("The child did not have this package yet. Try again."),
  busy: t("The child could not start the update. Try again."),
  invalid: t("The child did not understand the request."),
  no_response: t("The child did not answer the request."),
  did_not_return: t("The child did not come back after the update."),
  old_build: t("The child came back on the old build."),
};

const NOTES = {
  app_too_old: t("This child app is too old to update from here. Update it once on that machine."),
  manual: t("This installation is updated by hand on that machine."),
  no_package: t("No update package is published for this platform."),
};

export const ALLOW_NOTE = t("Turn on \"Let the Host update this app\" in the child's settings.");

const SKIPPED = {
  offline: t("offline"),
  not_allowed: t("not allowed"),
  up_to_date: t("up to date"),
  no_package: t("no package"),
  app_too_old: t("app too old"),
  manual: t("updated by hand"),
  updating: t("already updating"),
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
  } else if (phase === "updated") chip = { tone: "positive", label: t`Updated to v${target}` };
  else if (phase === "failed") chip = { tone: "negative", label: t("Update failed") };
  else if (eligibility === "up_to_date") chip = { tone: "positive", label: t("Up to date") };
  return {
    chip,
    percent: phase === "downloading" ? update.percent ?? null : null,
    action: eligibility === "ready" && !running ? t`Update to v${target}` : null,
    failure: phase === "failed" ? FAILURES[update.reason] || t("The update did not finish.") : null,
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

export const childCount = (count) => counted(count, "child", "children");

/** The line after "Update all": how many were asked, and why the others were not. */
export function applySummary({ requested = [], skipped = [] }) {
  const counts = new Map();
  for (const { reason } of skipped) counts.set(reason, (counts.get(reason) || 0) + 1);
  const rest = [...counts].map(([reason, count]) => `${count} ${SKIPPED[reason] || reason}`);
  const sent = t`Update requested for ${childCount(requested.length)}.`;
  return rest.length ? t`${sent} Skipped: ${rest.join(", ")}.` : sent;
}
