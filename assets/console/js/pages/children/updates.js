// Children: the packages this host offers to children, and a button to fetch them from the release.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { statusChip } from "../../components/badge.js";
import { card } from "../../components/card.js";
import { listRow } from "../../components/list.js";
import { loadingState } from "../../components/states.js";
import { childUpdateRows, fetchButtonState, summaryLine } from "./updates-model.js";

const POLL_MS = 1500;

function rowNode(row, hostVersion) {
  const detail = [row.isPublished ? t`${row.published} of v${hostVersion}` : row.published, row.attempt].filter(Boolean).join(" · ");
  return listRow({
    title: row.label,
    sub: el("span", {}, detail, row.error ? el("span", { class: "error", role: "status" }, ` ${row.error}`) : null),
    meta: statusChip(row.chip),
  });
}

/** The "Child updates" card. It loads itself, and polls only while the host reports a fetch in progress. */
export function childUpdatesCard() {
  const status = el("p", { class: "error", role: "alert" });
  const button = el("button", { class: "btn", type: "button" }, t("Fetch from release"));
  const body = el("div", {}, el("div", { class: "card-body" }, loadingState()));
  const node = card({ title: t("Child updates"), actions: button, body, flush: true, className: "child-updates" });
  let view = null;
  let pending = false;
  let timer = null;

  function draw(loadError = "") {
    const state = fetchButtonState(view, pending);
    button.textContent = state.label;
    button.disabled = state.disabled;
    button.setAttribute("aria-busy", String(state.disabled));
    if (!view) {
      body.replaceChildren(el("div", { class: "card-body" },
        loadError ? el("p", { class: "hint" }, t("Child updates are unavailable right now.")) : loadingState()));
      return;
    }
    const rows = childUpdateRows(view);
    body.replaceChildren(...[
      el("div", { class: "card-body" }, el("p", { class: "hint" }, summaryLine(view))),
      el("div", { class: "rows" }, rows.map((row) => rowNode(row, view.host_version))),
      status.textContent ? el("div", { class: "card-body" }, status) : null,
    ].filter(Boolean));
  }

  async function load() {
    clearTimeout(timer);
    let failure = "";
    try {
      view = await api.childUpdates();
    } catch (error) {
      failure = error.message;
    }
    if (!node.isConnected) return;
    draw(failure);
    if (view?.running) timer = setTimeout(load, POLL_MS);
  }

  button.addEventListener("click", async () => {
    if (button.disabled) return;
    pending = true;
    status.textContent = "";
    draw();
    try {
      await api.childUpdatesFetch();
    } catch (error) {
      // 409 means a fetch is already running; the poll below shows it.
      if (error.status !== 409) status.textContent = error.message;
    }
    pending = false;
    await load();
  });

  load();
  return node;
}
