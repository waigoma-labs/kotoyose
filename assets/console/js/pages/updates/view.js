import { el } from "../../core/dom.js";
import { statusChip } from "../../components/badge.js";
import { card } from "../../components/card.js";
import { errorLine, notice } from "../../components/states.js";

const repository = "waigoma-labs/kotoyose";
const releases = `https://github.com/${repository}/releases`;

const phases = {
  checking: { label: "Checking", tone: "ring-positive" },
  available: { label: "Available", tone: "positive" },
  up_to_date: { label: "Up to date", tone: "positive" },
  downloading: { label: "Downloading", tone: "ring-positive" },
  ready: { label: "Ready", tone: "positive" },
  waiting: { label: "Waiting", tone: "warning" },
  installing: { label: "Installing", tone: "ring-positive" },
  restarting: { label: "Restarting", tone: "ring-positive" },
  installed: { label: "Installed", tone: "positive" },
  failed: { label: "Failed", tone: "negative" },
};
const checkable = new Set(["idle", "available", "up_to_date"]);
const stepPhases = new Set(["downloading", "ready", "waiting", "installing", "restarting", "installed"]);
// While an update is under way, or waits for its own restart, the card above owns restarting.
const updateOwnsRestart = new Set(["checking", "downloading", "ready", "waiting", "installing", "restarting", "installed"]);

function version(value) {
  return value ? `v${value.replace(/^v/, "")}` : "—";
}

function checkedTime(timestamp) {
  if (!timestamp) return null;
  const minutes = Math.max(0, Math.floor((Date.now() - Date.parse(timestamp)) / 60000));
  const hours = Math.floor(minutes / 60);
  const days = Math.floor(hours / 24);
  const age = minutes < 60 ? `${minutes} min` : hours < 48 ? `${hours} hr` : `${days} days`;
  return el("time", { class: "muted small", datetime: timestamp },
    minutes === 0 ? "checked just now" : `checked ${age} ago`);
}

function releaseLink(url, label) {
  const href = typeof url === "string" && url.startsWith(`${releases}/tag/`) ? url : releases;
  return el("a", { href }, label);
}

/** What a restart waits for or stops: turns and background commands are counted together. */
function workCount(count) {
  return `${count} ${count === 1 ? "turn or command" : "turns or commands"}`;
}

function steps(view, button) {
  const { phase, progress, running_turns: turns } = view;
  const interrupt = () => button("Interrupt and restart", "interrupt");
  const restart = {
    ready: () => turns > 0
      ? [notice(`${workCount(turns)} ${turns === 1 ? "is" : "are"} running. Restart waits until they finish, or interrupt them now.`),
        el("div", { class: "updates-inline" }, button("Restart when idle", "apply", true), interrupt())]
      : button("Restart now", "apply", true),
    waiting: () => view.interrupting
      ? el("p", { role: "status" }, "Interrupting turns…")
      : [
        el("p", { role: "status" }, `Waiting for ${workCount(turns)} to finish…`),
        el("div", { class: "updates-inline" }, interrupt(), button("Cancel", "cancel")),
      ],
    installing: () => el("p", { role: "status" }, "Installing the update…"),
    restarting: () => el("p", { role: "status" }, "Restarting… the page reconnects by itself."),
    installed: () => el("p", { role: "status" }, "Update installed. Restart Kotoyose to finish."),
  };
  const step = (label, state, content) => el("li", {
    "aria-current": state === "current" ? "step" : null,
    class: state === "finished" ? "updates-step-finished" : null,
  }, el("span", { class: "updates-step-label" }, label,
    state === "finished" ? [
      el("span", { "aria-hidden": "true" }, " ✓"),
      el("span", { class: "sr-only" }, " Completed"),
    ] : null), content);
  return el("ol", { class: "updates-steps" },
    step("Download and verify", phase === "downloading" ? "current" : "finished",
      phase === "downloading" ? el("progress", {
        "aria-label": "Download progress",
        max: progress?.total > 0 ? progress.total : null,
        value: progress?.total > 0 ? progress.bytes : null,
      }) : null),
    step("Restart", phase === "downloading" ? null : "current",
      restart[phase]?.()));
}

function restartContent(view, button) {
  const { supervised, restart_only: restartOnly, phase, running_turns: turns, interrupting } = view;
  if (restartOnly && phase === "restarting") {
    return el("p", { role: "status" }, "Restarting… the page reconnects by itself.");
  }
  if (restartOnly && phase === "waiting") {
    return interrupting ? el("p", { role: "status" }, "Interrupting turns…") : [
      el("p", { role: "status" }, `Waiting for ${workCount(turns)} to finish…`),
      el("div", { class: "updates-inline" },
        button("Interrupt and restart", "restartInterrupt"), button("Cancel", "cancel")),
    ];
  }
  if (updateOwnsRestart.has(phase)) {
    return el("p", { class: "hint" }, phase === "ready"
      ? "An update is downloaded. Restart from the steps above."
      : "Unavailable while an update is in progress.");
  }
  const unsupervised = supervised === false;
  return [
    turns > 0
      ? notice(`${workCount(turns)} ${turns === 1 ? "is" : "are"} running. Interrupting stops them. Chats can continue after the restart, commands do not.`)
      : null,
    el("div", { class: "updates-inline" },
      button("Restart when idle", "restart", false, unsupervised),
      button("Interrupt and restart", "restartInterrupt", false, unsupervised)),
    unsupervised
      ? el("p", { class: "hint" }, "Unavailable: nothing supervises this Host, so it would not come back after exiting.")
      : null,
  ];
}

function restartCard(view, button, requestError) {
  return card({ title: "Restart without updating", body: el("div", { class: "stack" },
    el("p", { class: "muted" }, "Starts the Host again from the executable now on disk. Nothing is installed."),
    requestError ? errorLine(requestError) : null,
    restartContent(view, button)) });
}

export function updatesCard(view, run, actionInFlight, requestError) {
  const {
    supported, running, latest, checked_at: checkedAt, phase, error, check_error: checkError,
    restart_only: restartOnly,
  } = view;
  const button = (label, action, primary = false, disabled = false) => el("button", {
    class: primary ? "btn btn-primary" : "btn",
    type: "button", disabled: disabled || Boolean(actionInFlight), onclick: () => run(action),
  }, label);
  // A request error belongs to the card whose button was pressed.
  const restart = restartCard(view, button, restartOnly ? requestError : null);
  const page = (update) => el("div", { class: "page-stack" }, update, restart);
  if (!supported) {
    return page(card({ body: el("div", { class: "stack" },
      el("p", {}, "Updates from the Console are available on Linux x64 hosts."),
      releaseLink(latest?.url, "GitHub Releases")) }));
  }

  const latestBadge = phase === "available" || phase === "up_to_date";
  const notes = latest ? releaseLink(latest.url, "Release notes") : null;
  return page(card({ body: el("div", { class: "stack" },
    el("dl", { class: "kv" },
      el("dt", {}, "Running"),
      el("dd", { class: "mono" }, version(running?.version)),
      el("dt", {}, "Latest"),
      el("dd", { class: "updates-inline" },
        el("span", { class: "mono" }, version(latest?.version)), latestBadge ? statusChip(phases[phase]) : null,
        checkedTime(checkedAt), phase !== "available" ? notes : null,
        !restartOnly && checkable.has(phase) || actionInFlight === "check"
          ? button(actionInFlight === "check" ? "Checking…" : "Check now", "check") : null),
      el("dt", {}, "Source"), el("dd", {}, releaseLink(null, `GitHub Releases · ${repository}`))),
    latestBadge || restartOnly ? null : statusChip(phases[phase]),
    checkError ? el("p", { class: "hint" }, checkError) : null,
    requestError && !restartOnly ? errorLine(requestError) : null,
    phase === "failed" ? [errorLine(error || "Update failed."), actionInFlight === "check" ? null : button("Try again", "check")] : null,
    latest && phase === "available" ? el("div", { class: "updates-inline" },
      button(`Update to ${version(latest.version)}`, "download", true), notes) : null,
    stepPhases.has(phase) && !restartOnly ? steps(view, button) : null) }));
}
