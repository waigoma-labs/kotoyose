// The "Conversation titles" card on Settings > Automation. A small model call names each new conversation;
// the candidate models are tried in order, and the connections that cannot be used here are shown with the reason.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { card } from "../../components/card.js";
import { checkbox, checkRow, field, fieldGroup, textInput } from "../../components/form.js";
import { errorLine, errorState, loadingState } from "../../components/states.js";
import { modelSelect } from "../chat/model-select.js";

const TITLES = {
  title: "Conversation titles",
  label: "Generate titles for new conversations",
  perHour: "Titles per hour",
  empty: "Saved, but no titles are generated yet: add a model.",
  load: () => api.titleGenerationSettings(),
  save: (body) => api.saveTitleGenerationSettings(body),
  sent: "The first request and reply of each new conversation (up to 1,000 characters each, attachments removed, secrets masked) are sent to the selected model.",
  explain: [
    "Models whose connection may use data for training are skipped for conversations on connections that do not.",
    "Subscription connections count against your plan's usage.",
    "No title is generated until you add a model.",
  ],
};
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

const OTHER_MODEL = { value: "__other__", label: "Other…" };

/** The catalog's models that an eligible connection can run: what the picker offers. `entry` is the catalog's own. */
export function modelOptions(catalog, connections) {
  const eligible = new Set(connections.filter((item) => item.eligible).map(({ name }) => name));
  return (catalog?.models ?? []).map((entry) => ({
    entry,
    value: entry.model_ref,
    model: entry.model ?? entry.model_ref.slice(entry.model_ref.indexOf("/") + 1),
    // The server's order of preference first, then the rest that can run it.
    connections: [...new Set([...(entry.connections ?? []).map(({ name }) => name), ...(entry.connection_options ?? [])])]
      .filter((name) => eligible.has(name)),
  })).filter((option) => option.connections.length);
}

/** The composer's model list, holding `options` only. */
export const modelChooser = ({ options, ...rest }) => modelSelect({
  catalog: { models: options.map(({ entry }) => entry) }, placeholder: "Choose a model", ...rest,
});

/**
 * One model and the connection it runs on. With the catalog the model is picked from a list and the connections narrow to
 * those that run it; "Other…" (and a missing catalog) takes any id. `select.value` and `model.value` are what gets saved.
 */
export function candidateRow(candidate, connections, bounds, onRemove, catalog = null) {
  const select = el("select", { class: "input", "aria-label": "Connection" });
  const showConnections = (offered, current) => {
    select.replaceChildren(...connectionOptions(offered, current));
    select.value = current ?? "";
  };
  const model = textInput(candidate.model ?? "", {
    "aria-label": "Model", maxlength: String(bounds.model_max_chars), autocomplete: "off",
  });
  const remove = el("button", { class: "btn btn-sm", type: "button", onclick: onRemove }, "Remove");
  const options = modelOptions(catalog, connections);
  showConnections(connections, candidate.connection);
  if (!options.length) return { node: el("div", { class: "model-candidate" }, model, select, remove), select, model };

  const runBy = (option) => connections.filter(({ name }) => option.connections.includes(name));
  const saved = options.find((option) => option.model === candidate.model && option.connections.includes(candidate.connection));
  const picker = modelChooser({
    options, label: "Model", other: OTHER_MODEL,
    value: saved?.value ?? (candidate.model ? OTHER_MODEL.value : ""),
  });
  picker.input.addEventListener("change", () => {
    const option = options.find((item) => item.value === picker.input.value);
    model.hidden = Boolean(option);
    select.hidden = false;
    model.value = option?.model ?? "";
    if (option) {
      showConnections(runBy(option), option.connections.includes(select.value) ? select.value : option.connections[0]);
    } else {
      showConnections(connections, select.value);
      model.focus?.();
    }
  });
  if (saved) showConnections(runBy(saved), candidate.connection);
  // Nothing chosen yet: the connection follows from the model.
  select.hidden = !picker.input.value;
  model.hidden = picker.input.value !== OTHER_MODEL.value;
  return { node: el("div", { class: "model-candidate" }, picker.node, model, select, remove), select, model };
}

const LEFT_OUT = [
  ["driver", "Codex and tools that connect over ACP (Cursor, Antigravity, Grok): their own tools cannot be switched off, and the text they would read may come from others"],
  ["child", "it runs on a child, not on this host"],
  ["bridge", "bridge connection"],
  ["auth", "this kind of login is not supported here"],
  ["isolation", "isolation is unavailable on this host"],
];

/** Why some connections are missing from the model list; null when all of them can be used. */
export function leftOutDetails(connections = []) {
  const groups = LEFT_OUT.map(([reason, text]) => [text, connections.filter((item) => !item.eligible && item.reason === reason)])
    .filter(([, items]) => items.length);
  if (!groups.length) return null;
  const total = groups.reduce((sum, [, items]) => sum + items.length, 0);
  return el("details", { class: "raw-details" },
    el("summary", {}, `Why ${total} ${total === 1 ? "connection is" : "connections are"} not offered`),
    groups.map(([text, items]) => el("p", { class: "hint" },
      el("span", { class: "mono" }, items.map(({ name }) => name).join(", ")), ` — ${text}.`)));
}

/** The candidate rows under their label, with "Add model" below them and what the list leaves out. */
export const candidatesField = (rowsBox, addButton, connections) => fieldGroup("Models, tried in order",
  el("div", { class: "model-candidates" }, rowsBox, el("div", {}, addButton), leftOutDetails(connections)));

/** What only matters once: folded, so the card stays short. */
export const explainDetails = (lines) => el("details", { class: "raw-details" },
  el("summary", {}, "How it works"), lines.map((text) => el("p", { class: "hint" }, text)));

export const countersLine = (counters) => el("p", { class: "small muted" },
  `Calls: ${counters?.calls ?? 0} · Successes: ${counters?.successes ?? 0} · Last error: ${counters?.last_error ?? "none"}`);

function settingForm(copy, data, { message = "", onSaved, catalog }) {
  const { bounds, connections = [] } = data;
  const maxRows = bounds.max_candidates;
  const perHourRange = bounds.max_per_hour;
  const enabled = checkbox(data.enabled === true);
  const perHour = textInput(String(data.max_per_hour), {
    "aria-label": copy.perHour, inputmode: "numeric", autocomplete: "off",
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
    }, catalog);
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
      status.textContent = `Row ${blank + 1}: choose a model.`;
      return;
    }
    save.disabled = true;
    try {
      const saved = await copy.save({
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

  return el("form", { class: "card-body form", onsubmit: submit },
    el("div", { class: "field-stack" }, checkRow(enabled, copy.label), el("p", { class: "hint" }, copy.sent)),
    candidatesField(rowsBox, addButton, connections),
    el("div", { class: "form-numbers" },
      field(copy.perHour, perHour, {
        hint: el("span", { class: "hint" }, `Allowed ${perHourRange.min} to ${perHourRange.max}.`),
      })),
    explainDetails(copy.explain),
    status,
    el("div", { class: "form-actions" }, countersLine(data.counters), el("div", { class: "form-actions-end" }, note, save)));
}

/** An enabled setting without a model does nothing, so the confirmation says so. */
function savedText(copy, saved) {
  return saved.enabled && !(saved.candidates ?? []).length
    ? copy.empty : "Saved.";
}

/** The model catalog for the pickers; without it the rows take a typed id. */
export const loadModelCatalog = () => api.componentsCatalog().catch(() => null);

/**
 * Card for a setting that calls a small model: on/off, the models tried in order, and calls per hour. `copy` holds its
 * texts and its API calls. It loads its own value so a failure here does not hide the rest of the page.
 */
export function modelSettingCard(copy) {
  const body = el("div", {}, loadingState());
  const root = card({ title: copy.title, ariaLabel: `${copy.title} setting`, flush: true, body });
  let catalog = null;
  const mount = (data, message = "") => {
    body.replaceChildren(settingForm(copy, data, {
      message,
      catalog,
      onSaved: (saved) => { if (root.isConnected) mount(saved, savedText(copy, saved)); },
    }));
  };
  const load = () => {
    body.replaceChildren(loadingState());
    Promise.all([copy.load(), loadModelCatalog()]).then(([data, models]) => {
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

export const titleGenerationCard = () => modelSettingCard(TITLES);
