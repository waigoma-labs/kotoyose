// Machine: the "Approval judge" card on Settings > General. Before a delegated agent's tool call is put to you, a model
// may allow or deny it itself and, if it is unsure, the parent agent is asked. The judge models are tried in order, like the
// title models, and the connections that cannot be used here are shown with the reason.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { card } from "../../components/card.js";
import { checkbox, checkRow, field, fieldGroup, textInput } from "../../components/form.js";
import { errorLine, errorState, loadingState } from "../../components/states.js";
import { candidateRow, loadModelCatalog } from "./title-generation.js";

const LABEL = "Let a model approve or deny delegated agents' tool calls before asking me";
const EXPLAIN = [
  "When a delegated agent needs approval, the selected model may allow or deny the call itself. If it is unsure, the parent agent is asked. Whatever neither settles still comes to you.",
  "The tool call, its input and the agent's first request (secrets masked) are sent to the selected model. Models whose connection may use data for training are skipped for agents on connections that do not.",
  "Neither step can allow more than the delegation's limit permits. Subscription connections count against your plan's usage.",
  "Nothing is judged until you add a model, and the parent is not asked while no model is added.",
];

function judgeForm(data, { message = "", onSaved, catalog }) {
  const { bounds, connections = [] } = data;
  const perHourRange = bounds.max_per_hour;
  const windowRange = bounds.parent_window_seconds;
  const enabled = checkbox(data.enabled === true);
  const perHour = textInput(String(data.max_per_hour), {
    "aria-label": "Judge calls per hour", inputmode: "numeric", autocomplete: "off",
  });
  const parentWindow = textInput(String(data.parent_window_seconds), {
    "aria-label": "Parent window (seconds)", inputmode: "numeric", autocomplete: "off",
  });
  const rowsBox = el("div", { class: "field-stack" });
  const rows = [];
  const status = errorLine("");
  const note = el("p", { class: "small muted", role: "status" }, message || null);
  const save = el("button", { class: "btn btn-primary", type: "submit" }, "Save");
  const addButton = el("button", { class: "btn btn-sm", type: "button" }, "Add model");
  const eligibleFirst = () => connections.find((item) => item.eligible)?.name ?? "";

  const syncAdd = () => {
    addButton.disabled = rows.length >= bounds.max_candidates || !connections.some((item) => item.eligible);
  };
  const addRow = (candidate) => {
    const row = candidateRow(candidate, connections, bounds, () => {
      rows.splice(rows.indexOf(row), 1);
      row.node.remove();
      syncAdd();
    }, catalog);
    rows.push(row);
    rowsBox.append(row.node);
    syncAdd();
  };
  addButton.addEventListener("click", () => {
    if (!addButton.disabled) addRow({ connection: eligibleFirst(), model: "" });
  });
  for (const candidate of data.candidates ?? []) addRow(candidate);

  const wholeNumber = (raw) => (/^\d+$/.test(raw.trim()) ? Number(raw.trim()) : null);
  const parsePerHour = (raw) => {
    const value = wholeNumber(raw);
    return value !== null && value >= perHourRange.min && value <= perHourRange.max ? value : null;
  };
  // 0 means "do not ask the parent"; otherwise the server's range.
  const parseWindow = (raw) => {
    const value = wholeNumber(raw);
    return value !== null && (value === 0 || (value >= windowRange.min && value <= windowRange.max)) ? value : null;
  };

  const submit = async (event) => {
    event.preventDefault();
    if (save.disabled) return;
    status.textContent = "";
    note.textContent = "";
    const maxPerHour = parsePerHour(perHour.value);
    if (maxPerHour === null) {
      status.textContent = `Calls per hour: enter a whole number from ${perHourRange.min} to ${perHourRange.max}.`;
      return;
    }
    const windowSeconds = parseWindow(parentWindow.value);
    if (windowSeconds === null) {
      status.textContent = `Parent window: enter 0, or a whole number from ${windowRange.min} to ${windowRange.max}.`;
      return;
    }
    const blank = rows.findIndex((row) => row.model.value.trim() === "");
    if (blank >= 0) {
      status.textContent = `Row ${blank + 1}: choose a model.`;
      return;
    }
    save.disabled = true;
    try {
      const saved = await api.saveApprovalJudgeSettings({
        enabled: enabled.checked,
        max_per_hour: maxPerHour,
        parent_window_seconds: windowSeconds,
        candidates: rows.map((row) => ({ connection: row.select.value, model: row.model.value.trim() })),
      });
      onSaved(saved);
    } catch (error) {
      // The server's 422 message is shown as is.
      status.textContent = error.message;
      save.disabled = false;
    }
  };

  const counters = data.counters ?? {};
  return el("form", { class: "card-body form", onsubmit: submit },
    checkRow(enabled, LABEL),
    el("div", { class: "form-grid" },
      field("Judge calls per hour", perHour, {
        hint: el("span", { class: "hint" }, `Allowed ${perHourRange.min} to ${perHourRange.max}.`),
      }),
      field("Parent window (seconds)", parentWindow, {
        hint: el("span", { class: "hint" }, `0 does not ask the parent agent. Otherwise ${windowRange.min} to ${windowRange.max}.`),
      }),
      fieldGroup("Models, tried in order", el("div", {}, rowsBox, el("div", { class: "form-actions" }, addButton)), { wide: true })),
    el("p", { class: "small muted" },
      `Calls: ${counters.calls ?? 0} · Successes: ${counters.successes ?? 0} · Last error: ${counters.last_error ?? "none"}`),
    EXPLAIN.map((text) => el("p", { class: "hint" }, text)),
    el("div", { class: "form-actions" }, status, el("div", { class: "form-actions-end" }, note, save)));
}

/** Card element; it loads its own value so a failure here does not hide the rest of the Machine page. */
export function approvalJudgeCard() {
  const body = el("div", {}, loadingState());
  const root = card({ title: "Approval judge", ariaLabel: "Approval judge setting", flush: true, body });
  let catalog = null;
  const mount = (data, message = "") => {
    body.replaceChildren(judgeForm(data, {
      message,
      catalog,
      onSaved: (saved) => { if (root.isConnected) mount(saved, "Saved."); },
    }));
  };
  const load = () => {
    body.replaceChildren(loadingState());
    Promise.all([api.approvalJudgeSettings(), loadModelCatalog()]).then(([data, models]) => {
      if (!root.isConnected) return;
      catalog = models;
      mount(data);
    }, (error) => {
      if (!root.isConnected) return;
      const retry = el("button", { class: "btn btn-sm", type: "button", onclick: load }, "Retry");
      body.replaceChildren(el("div", { class: "card-body" }, errorState(`Could not load the setting: ${error.message}`, retry)));
    });
  };
  load();
  return root;
}
