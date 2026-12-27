// Settings > Updates: the newest version and what to press for it, and a restart without an update.

import { el } from "../../core/dom.js";
import { counted, t } from "../../core/i18n.js";
import { settingList, settingRow, stateText } from "../../components/setting-row.js";
import { errorLine } from "../../components/states.js";

const releases = "https://github.com/waigoma-labs/kotoyose/releases";
const checkable = new Set(["idle", "available", "up_to_date"]);
// While an update is under way, or waits for its own restart, its row owns restarting.
const updateOwnsRestart = new Set(["checking", "downloading", "ready", "waiting", "installing", "restarting", "installed"]);
const COMES_BACK = t("Restarting… this page comes back by itself.");

const version = (value) => (value ? value.replace(/^v/, "") : "—");

function checkedText(timestamp) {
  if (!timestamp) return t("Not checked yet");
  const minutes = Math.max(0, Math.floor((Date.now() - Date.parse(timestamp)) / 60000));
  const hours = Math.floor(minutes / 60);
  const age = minutes < 1 ? t("just now") : minutes < 60 ? counted(minutes, "minute ago", "minutes ago")
    : hours < 48 ? counted(hours, "hour ago", "hours ago") : counted(Math.floor(hours / 24), "day ago", "days ago");
  return [t("Checked "), el("time", { datetime: timestamp }, age)];
}

function releaseLink(url, label) {
  return el("a", { href: typeof url === "string" && url.startsWith(`${releases}/tag/`) ? url : releases }, label);
}

/** What a restart waits for or stops: turns and background commands are counted together. */
const workCount = (count) => counted(count, "chat or command", "chats or commands");
const running = (count) => t`${workCount(count)} ${count === 1 ? "is" : "are"} running.`;

const STOPPING = t("Stopped chats can continue; commands cannot.");

const actions = (...buttons) => el("div", { class: "updates-inline" }, buttons);
const said = (text) => el("p", { role: "status" }, text);

/** Waiting for the running work before a restart, with the way to stop waiting. */
function waiting(view, button, interrupt) {
  return view.interrupting ? said(t("Stopping chats…")) : [
    said(t`Waiting for ${workCount(view.running_turns)} to finish…`),
    actions(button(t("Stop chats and restart now"), interrupt), button(t("Cancel"), "cancel")),
  ];
}

/** The first row: which version this is, or how far the update is. */
function versionRow(view, button, requestError, inFlight) {
  const { phase, restart_only: restartOnly, latest, progress, running_turns: turns, error, check_error: checkError } = view;
  const next = version(latest?.version);
  const news = latest ? releaseLink(latest.url, t("What's new")) : null;
  const states = {
    available: () => ({ title: t`Version ${next} is available`, body: actions(button(t`Update to ${next}`, "download", true)) }),
    up_to_date: () => ({ title: t("Kotoyose is up to date") }),
    checking: () => ({ title: t("Looking for updates…") }),
    downloading: () => ({ title: t`Downloading version ${next}`, body: el("progress", {
      "aria-label": t("Download progress"),
      max: progress?.total > 0 ? progress.total : null,
      value: progress?.total > 0 ? progress.bytes : null,
    }) }),
    ready: () => ({ title: t`Version ${next} is ready to install`, body: turns > 0 ? [
      el("p", {}, `${running(turns)} ${STOPPING}`),
      actions(button(t("Restart when chats finish"), "apply", true), button(t("Stop chats and restart now"), "interrupt")),
    ] : actions(button(t("Restart now"), "apply", true)) }),
    waiting: () => ({ title: t`Version ${next} is ready to install`, body: waiting(view, button, "interrupt") }),
    installing: () => ({ title: t`Installing version ${next}`, body: said(t("Installing the update…")) }),
    restarting: () => ({ title: t`Installing version ${next}`, body: said(COMES_BACK) }),
    installed: () => ({ title: t`Version ${next} is installed`, body: said(t("Restart Kotoyose to finish.")) }),
    failed: () => ({ title: t("The update did not finish"), body: [
      errorLine(error || t("Update failed.")), inFlight === "check" ? null : actions(button(t("Try again"), "check"))] }),
  };
  // A restart without an update leaves this row as it is.
  const { title, body = null } = (!restartOnly && states[phase]?.()) || { title: `Kotoyose ${version(view.running?.version)}` };
  const canCheck = !restartOnly && checkable.has(phase);
  const about = [states[phase] || news ? version(view.running?.version) : null, canCheck ? checkedText(view.checked_at) : null, news].filter(Boolean);
  const row = settingRow({ title, description: about.flatMap((part, index) => (index ? [" · ", part] : [part])) });
  if (canCheck || inFlight === "check") row.setSide(button(inFlight === "check" ? t("Checking…") : t("Check now"), "check"));
  row.setPanel(body);
  row.showPanel(Boolean(body));
  row.setError(requestError || "");
  row.setNote(checkError || "");
  return row;
}

function restartRow(view, button, requestError) {
  const { supervised, restart_only: restartOnly, phase, running_turns: turns } = view;
  const row = settingRow({ title: t("Restart without updating") });
  row.setError(requestError || "");
  const unsupervised = supervised === false;
  let body = null;
  if (restartOnly && phase === "restarting") body = said(COMES_BACK);
  else if (restartOnly && phase === "waiting") body = waiting(view, button, "restartInterrupt");
  else if (unsupervised) {
    row.setSide(button(t("Restart"), "restart", false, true));
    row.setNote(t("Not available: nothing would start Kotoyose again after it stops. Restart it by hand."));
  } else if (turns > 0) {
    body = [
      el("p", {}, `${running(turns)} ${STOPPING}`),
      actions(button(t("Restart when chats finish"), "restart"), button(t("Stop chats and restart now"), "restartInterrupt")),
    ];
  } else row.setSide(button(t("Restart"), "restart"));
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
      description: [t("This installation cannot update itself. "), releaseLink(view.latest?.url, t("Get it on GitHub"))],
    });
    row.setSide(stateText(t("Update by hand")));
    return settingList([row, restart].filter(Boolean));
  }
  return settingList([
    versionRow(view, button, restartOnly ? null : requestError, inFlight),
    restart,
  ].filter(Boolean));
}
