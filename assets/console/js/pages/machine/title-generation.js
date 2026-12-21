// Machine: the "Conversation titles" card on Settings > General. A small model call names each new conversation;
// the candidate models are tried in order, and the connections that cannot be used here are shown with the reason.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { card } from "../../components/card.js";
import { checkbox, checkRow, field, fieldGroup, textInput } from "../../components/form.js";
import { errorLine, errorState, loadingState } from "../../components/states.js";

const LABEL = "Generate titles for new conversations";
const EXPLAIN = [
  "The first request and reply of each new conversation (up to 1,000 characters each, attachments removed, secrets masked) are sent to the selected model.",
  "Models whose connection may use data for training are skipped for conversations on connections that do not.",
  "Subscription connections count against your plan's usage.",
  "No title is generated until you add a model.",
];
const REASONS = {
  child: "runs on a child",
  bridge: "bridge connection",
  driver: "codex / ACP not supported",
  auth: "unsupported auth for this driver",
  isolation: "isolation unavailable on this host",
};

/** Connection choices for one row. Ineligible ones stay listed, disabled, with the reason; a name that no longer exists is kept the same way. */
function connectionOptions(connections, current) {
  const known = connections.some((item) => item.name === current);
  const missing = !known && current ? [{ name: current, eligible: false, reason: null, missing: true }] : [];
  return [...missing, ...connections].map((item) => {
    if (item.missing) return el("option", { value: item.name, disabled: true }, `${item.name} (not found)`);
    if (item.eligible) return el("option", { value: item.name }, item.name);
    const reason = REASONS[item.reason] ?? item.reason;
    return el("option", { value: item.name, disabled: true }, `${item.name} (${reason})`);
  });
}

export function candidateRow(candidate, connections, bounds, onRemove) {
  const select = el("select", { class: "input", "aria-label": "Connection" },
    connectionOptions(connections, candidate.connection));
  select.value = candidate.connection ?? "";
  const model = textInput(candidate.model ?? "", {
    "aria-label": "Model", maxlength: String(bounds.model_max_chars), autocomplete: "off",
  });
  const remove = el("button", { class: "btn btn-sm", type: "button", onclick: onRemove }, "Remove");
  const node = el("div", { class: "kv-row" }, select, model, remove);
  return { node, select, model };
}

function titleForm(data, { message = "", onSaved }) {
  const { bounds, connections = [] } = data;
  const maxRows = bounds.max_candidates;
  const perHourRange = bounds.max_per_hour;
  const enabled = checkbox(data.enabled === true);
  const perHour = textInput(String(data.max_per_hour), {
    "aria-label": "Titles per hour", inputmode: "numeric", autocomplete: "off",
  });
  const rowsBox = el("div", { class: "field-stack" });
  const rows = [];
  const status = errorLine("");
  const note = el("p", { class: "small muted", role: "status" }, message || null);
  const save = el("button", { class: "btn btn-primary", type: "submit" }, "Save");
  const addButton = el("button", { class: "btn btn-sm", type: "button" }, "Add model");
  const eligibleFirst = () => connections.find((item) => item.eligible)?.name ?? "";

  const syncAdd = () => {
    addButton.disabled = rows.length >= maxRows || !connections.some((item) => item.eligible);
  };
  const addRow = (candidate) => {
    const row = candidateRow(candidate, connections, bounds, () => {
      rows.splice(rows.indexOf(row), 1);
      row.node.remove();
      syncAdd();
    });
    rows.push(row);
    rowsBox.append(row.node);
    syncAdd();
  };
  addButton.addEventListener("click", () => {
    if (!addButton.disabled) addRow({ connection: eligibleFirst(), model: "" });
  });
  for (const candidate of data.candidates ?? []) addRow(candidate);

  const parsePerHour = (raw) => {
    const text = raw.trim();
    const value = Number(text);
    return /^\d+$/.test(text) && value >= perHourRange.min && value <= perHourRange.max ? value : null;
  };

  const submit = async (event) => {
    event.preventDefault();
    if (save.disabled) return;
    status.textContent = "";
    note.textContent = "";
    const maxPerHour = parsePerHour(perHour.value);
    if (maxPerHour === null) {
      status.textContent = `Enter a whole number from ${perHourRange.min} to ${perHourRange.max}.`;
      return;
    }
    const blank = rows.findIndex((row) => row.model.value.trim() === "");
    if (blank >= 0) {
      status.textContent = `Row ${blank + 1}: enter a model.`;
      return;
    }
    save.disabled = true;
    try {
      const saved = await api.saveTitleGenerationSettings({
        enabled: enabled.checked,
        max_per_hour: maxPerHour,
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
      field("Titles per hour", perHour, {
        hint: el("span", { class: "hint" }, `Allowed ${perHourRange.min} to ${perHourRange.max}.`),
      }),
      fieldGroup("Models, tried in order", el("div", {}, rowsBox, el("div", { class: "form-actions" }, addButton)), { wide: true })),
    el("p", { class: "small muted" },
      `Calls: ${counters.calls ?? 0} · Successes: ${counters.successes ?? 0} · Last error: ${counters.last_error ?? "none"}`),
    EXPLAIN.map((text) => el("p", { class: "hint" }, text)),
    el("div", { class: "form-actions" }, status, el("div", { class: "form-actions-end" }, note, save)));
}

/** Card element; it loads its own value so a failure here does not hide the rest of the Machine page. */
export function titleGenerationCard() {
  const body = el("div", {}, loadingState());
  const root = card({ title: "Conversation titles", ariaLabel: "Conversation titles setting", flush: true, body });
  const mount = (data, message = "") => {
    body.replaceChildren(titleForm(data, {
      message,
      onSaved: (saved) => { if (root.isConnected) mount(saved, "Saved."); },
    }));
  };
  const load = () => {
    body.replaceChildren(loadingState());
    api.titleGenerationSettings().then((data) => {
      if (!root.isConnected) return;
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
