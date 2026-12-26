// Settings > Updates: the newest version and what to press for it, the check, and a restart without an update.

import { el } from "../../core/dom.js";
import { settingList, settingRow, stateText } from "../../components/setting-row.js";
import { errorLine } from "../../components/states.js";

const releases = "https://github.com/waigoma-labs/kotoyose/releases";
const checkable = new Set(["idle", "available", "up_to_date"]);
// While an update is under way, or waits for its own restart, its row owns restarting.
const updateOwnsRestart = new Set(["checking", "downloading", "ready", "waiting", "installing", "restarting", "installed"]);
const COMES_BACK = "Restarting… this page comes back by itself.";

const version = (value) => (value ? value.replace(/^v/, "") : "—");

function checkedText(timestamp) {
  if (!timestamp) return "Not checked yet.";
  const minutes = Math.max(0, Math.floor((Date.now() - Date.parse(timestamp)) / 60000));
  const hours = Math.floor(minutes / 60);
  const plural = (value, unit) => `${value} ${unit}${value === 1 ? "" : "s"} ago`;
  const age = minutes < 1 ? "just now" : minutes < 60 ? plural(minutes, "minute")
    : hours < 48 ? plural(hours, "hour") : plural(Math.floor(hours / 24), "day");
  return ["Last checked ", el("time", { datetime: timestamp }, age), "."];
}

function releaseLink(url, label) {
  return el("a", { href: typeof url === "string" && url.startsWith(`${releases}/tag/`) ? url : releases }, label);
}

/** What a restart waits for or stops: turns and background commands are counted together. */
const workCount = (count) => `${count} ${count === 1 ? "chat or command" : "chats or commands"}`;
const running = (count) => `${workCount(count)} ${count === 1 ? "is" : "are"} running.`;

const actions = (...buttons) => el("div", { class: "updates-inline" }, buttons);
const said = (text) => el("p", { role: "status" }, text);

/** Waiting for the running work before a restart, with the way to stop waiting. */
function waiting(view, button, interrupt) {
  return view.interrupting ? said("Stopping chats…") : [
    said(`Waiting for ${workCount(view.running_turns)} to finish…`),
    actions(button("Stop chats and restart now", interrupt), button("Cancel", "cancel")),
  ];
}

/** The first row: which version this is, or how far the update is. */
function versionRow(view, button, requestError, inFlight) {
  const { phase, restart_only: restartOnly, latest, progress, running_turns: turns, error, check_error: checkError } = view;
  const have = `You have ${version(view.running?.version)}. `;
  const next = version(latest?.version);
  const news = latest ? releaseLink(latest.url, "See what is new") : null;
  const states = {
    available: () => ({ title: `Version ${next} is available`, body: actions(button(`Update to ${next}`, "download", true)) }),
    up_to_date: () => ({ title: "Kotoyose is up to date" }),
    checking: () => ({ title: "Looking for updates…" }),
    downloading: () => ({ title: `Downloading version ${next}`, body: el("progress", {
      "aria-label": "Download progress",
      max: progress?.total > 0 ? progress.total : null,
      value: progress?.total > 0 ? progress.bytes : null,
    }) }),
    ready: () => ({ title: `Version ${next} is ready to install`, body: turns > 0 ? [
      el("p", {}, `${running(turns)} Kotoyose waits for ${turns === 1 ? "it" : "them"}, then restarts. This page comes back by itself.`),
      actions(button("Restart when chats finish", "apply", true), button("Stop chats and restart now", "interrupt")),
    ] : actions(button("Restart now", "apply", true)) }),
    waiting: () => ({ title: `Version ${next} is ready to install`, body: waiting(view, button, "interrupt") }),
    installing: () => ({ title: `Installing version ${next}`, body: said("Installing the update…") }),
    restarting: () => ({ title: `Installing version ${next}`, body: said(COMES_BACK) }),
    installed: () => ({ title: `Version ${next} is installed`, body: said("Restart Kotoyose to finish.") }),
    failed: () => ({ title: "The update did not finish", body: [
      errorLine(error || "Update failed."), inFlight === "check" ? null : actions(button("Try again", "check"))] }),
  };
  // A restart without an update leaves this row as it is.
  const { title, body = null } = (!restartOnly && states[phase]?.()) || { title: `Kotoyose ${version(view.running?.version)}` };
  const row = settingRow({ title, description: [states[phase] || news ? have : null, news] });
  row.setPanel(body);
  row.showPanel(Boolean(body));
  row.setError(requestError || "");
  row.setNote(checkError || "");
  return row;
}

function checkRow(view, button, inFlight) {
  const row = settingRow({ title: "Look for updates", description: checkedText(view.checked_at) });
  row.setSide(button(inFlight === "check" ? "Checking…" : "Check now", "check"));
  return row;
}

function restartRow(view, button, requestError) {
  const { supervised, restart_only: restartOnly, phase, running_turns: turns } = view;
  const row = settingRow({ title: "Restart without updating", description: "Starts Kotoyose again. Nothing is installed." });
  row.setError(requestError || "");
  const unsupervised = supervised === false;
  let body = null;
  if (restartOnly && phase === "restarting") body = said(COMES_BACK);
  else if (restartOnly && phase === "waiting") body = waiting(view, button, "restartInterrupt");
  else if (unsupervised) {
    row.setSide(button("Restart", "restart", false, true));
    row.setNote("Not available: nothing would start Kotoyose again after it stops. Restart it by hand.");
  } else if (turns > 0) {
    body = [
      el("p", {}, `${running(turns)} Chats that are stopped can continue after the restart, commands do not.`),
      actions(button("Restart when chats finish", "restart"), button("Stop chats and restart now", "restartInterrupt")),
    ];
  } else row.setSide(button("Restart", "restart"));
  row.setPanel(body);
  row.showPanel(Boolean(body));
  return row;
}

export function updatesList(view, run, inFlight, requestError) {
  const { supported, phase, restart_only: restartOnly } = view;
  const button = (label, action, primary = false, disabled = false) => el("button", {
    class: primary ? "btn btn-primary" : "btn",
    type: "button", disabled: disabled || Boolean(inFlight), onclick: () => run(action),
  }, label);
  // A request error belongs to the row whose button was pressed.
  const restart = restartOnly || !updateOwnsRestart.has(phase) ? restartRow(view, button, restartOnly ? requestError : null) : null;
  if (!supported) {
    const row = settingRow({
      title: `Kotoyose ${version(view.running?.version)}`,
      description: ["Updating from here works on Linux x64 only. ", releaseLink(view.latest?.url, "Get new versions on GitHub")],
    });
    row.setSide(stateText("Update by hand"));
    return settingList([row, restart].filter(Boolean));
  }
  return settingList([
    versionRow(view, button, restartOnly ? null : requestError, inFlight),
    (!restartOnly && checkable.has(phase)) || inFlight === "check" ? checkRow(view, button, inFlight) : null,
    restart,
  ].filter(Boolean));
}
