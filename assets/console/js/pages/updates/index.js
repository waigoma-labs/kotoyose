import { api } from "../../core/api.js";
import { el, preservingFocus } from "../../core/dom.js";
import { pageHeader } from "../../components/page.js";
import { errorState, loadingState } from "../../components/states.js";
import { settingList } from "../../components/setting-row.js";
import { updatesList } from "./view.js";

const pollInterval = 1000;
const restartTimeout = 90000;
const pollingPhases = new Set(["checking", "downloading", "waiting", "installing"]);
const restartPhases = new Set(["waiting", "installing", "restarting"]);
const actions = {
  check: () => api.hostUpdateCheck(),
  download: () => api.hostUpdateDownload(),
  apply: () => api.hostUpdateApply(false),
  interrupt: () => api.hostUpdateApply(true),
  cancel: () => api.hostUpdateCancel(),
  restart: () => api.hostRestart(false),
  restartInterrupt: () => api.hostRestart(true),
};
const updateStarts = new Set(["apply", "interrupt"]);
const restartStarts = new Set(["restart", "restartInterrupt"]);

function differs(before, after) {
  return Boolean(before && after && before !== after);
}

export function renderUpdates(main, { title = "Updates", refreshHost } = {}) {
  const body = el("div", {}, settingList(loadingState()));
  main.append(pageHeader({ title, subtitle: "Get new versions of Kotoyose, or restart it." }), body);
  let active = true;
  let timer;
  let actionInFlight;
  let pollController;
  let view;
  let requestError;
  let healthController;
  let reloadTimer;

  function draw() {
    if (!active) return;
    preservingFocus(body, () => body.replaceChildren(view
      ? updatesList(view, run, actionInFlight, requestError)
      : settingList(errorState(requestError,
        el("button", { class: "btn", type: "button", disabled: Boolean(pollController), onclick: () => load() }, "Try again")))));
  }

  function reload() {
    clearTimeout(timer);
    clearTimeout(reloadTimer);
    healthController?.abort();
    if (active) location.reload();
  }

  function reconnect(previous) {
    healthController = new AbortController();
    let failed = false;
    async function probe() {
      let ok = false;
      let health;
      try {
        const response = await fetch("/health", {
          cache: "no-store", credentials: "omit", signal: healthController.signal,
        });
        ok = response.ok;
        if (ok) health = await response.json?.();
      } catch {
        // A disconnected host counts as a failed health probe.
      }
      if (!active || healthController.signal.aborted) return;
      // A quick restart can fall between two probes, so a new process id counts too.
      if (ok && (failed || differs(previous?.version, health?.version) || differs(previous?.instance, health?.instance))) {
        reload();
        return;
      }
      failed ||= !ok;
      timer = setTimeout(probe, pollInterval);
    }
    reloadTimer = setTimeout(reload, restartTimeout);
    void probe();
  }

  async function load({ action, actionError } = {}) {
    if (!active || actionInFlight || pollController) return;
    const controller = new AbortController();
    pollController = controller;
    const previous = view;
    const restartPending = restartPhases.has(previous?.phase);
    try {
      const next = await api.hostUpdate({
        signal: controller.signal,
        redirectOnUnauthorized: !restartPending,
      });
      if (!active || controller.signal.aborted) return;
      const versionChanged = differs(previous?.running?.version, next.running?.version);
      const restarted = differs(previous?.running?.instance, next.running?.instance);
      // Cancellation, swap failure, and an unsupervised install can resolve without a restart.
      const resolvedLocally = next.phase === "ready"
        || next.phase === "failed" || (next.phase === "installed" && next.supervised === false)
        || (previous?.restart_only && !restarted);
      if (versionChanged || (restartPending && (restarted || (!restartPhases.has(next.phase) && !resolvedLocally)))) {
        reload();
        return;
      }
      view = next;
      requestError = actionError;
    } catch (error) {
      if (!active || controller.signal.aborted) return;
      if (restartPending && error.status === 401) {
        reload();
        return;
      }
      requestError = actionError || error.message;
    } finally {
      if (pollController === controller) pollController = undefined;
    }
    if (view?.phase === "restarting" && view.supervised !== false) {
      draw();
      reconnect(previous?.running ?? view.running);
      return;
    }
    if (action || (previous && previous.phase !== view?.phase)) void refreshHost?.();
    draw();
    if (pollingPhases.has(view?.phase) || view?.phase === "restarting") {
      timer = setTimeout(load, pollInterval);
    }
  }

  async function run(action) {
    if (actionInFlight || !active) return;
    clearTimeout(timer);
    pollController?.abort();
    pollController = undefined;
    actionInFlight = action;
    requestError = null;
    draw();
    let actionError;
    try {
      await actions[action]();
      // The server can exit before the first follow-up snapshot.
      if (updateStarts.has(action)) view = { ...view, phase: "waiting" };
      if (restartStarts.has(action)) view = { ...view, phase: "waiting", restart_only: true };
    } catch (error) {
      actionError = error.message;
    } finally {
      actionInFlight = undefined;
      await load({ action, actionError });
    }
  }

  void load();
  return () => {
    active = false;
    clearTimeout(timer);
    clearTimeout(reloadTimer);
    healthController?.abort();
    pollController?.abort();
  };
}
