// The models an AI helper may use: one row per model with the connection it runs on, and why some connections are
// not offered.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { effortStepsFor, rawModelId } from "../../core/model-catalog.js";
import { selectInput, setSelectChoices, textInput } from "../../components/form.js";
import { effortLabel } from "../../components/model-label.js";
import { modelSelect } from "../chat/model-select.js";

const REASONS = {
  child: t("runs on another computer"),
  bridge: t("bridge connection"),
  driver: t("Codex and ACP tools cannot do this"),
  auth: t("this kind of login cannot do this"),
  isolation: t("no sandbox on this computer"),
};

/** Connection choices for one row. Ineligible ones stay listed, disabled, with the reason; a name that no longer exists is kept the same way. */
function connectionOptions(connections, current) {
  const known = connections.some((item) => item.name === current);
  const missing = !known && current ? [{ name: current, eligible: false, reason: null, missing: true }] : [];
  return [...missing, ...connections].map((item) => {
    if (item.missing) return el("option", { value: item.name, disabled: true }, t`${item.name} (not found)`);
    if (item.eligible) return el("option", { value: item.name }, item.name);
    const reason = REASONS[item.reason] ?? item.reason;
    return el("option", { value: item.name, disabled: true }, `${item.name} (${reason})`);
  });
}

const OTHER_MODEL = { value: "__other__", label: t("Other…") };

/** The catalog's models that an eligible connection can run: what the picker offers. `entry` is the catalog's own. */
export function modelOptions(catalog, connections) {
  const eligible = new Set(connections.filter((item) => item.eligible).map(({ name }) => name));
  return (catalog?.models ?? []).map((entry) => ({
    entry,
    value: entry.model_ref,
    model: rawModelId(entry),
    // The server's order of preference first, then the rest that can run it.
    connections: [...new Set([...(entry.connections ?? []).map(({ name }) => name), ...(entry.connection_options ?? [])])]
      .filter((name) => eligible.has(name)),
  })).filter((option) => option.connections.length);
}

/** The composer's model list, holding `options` only. */
export const modelChooser = ({ options, ...rest }) => modelSelect({
  catalog: { models: options.map(({ entry }) => entry) }, placeholder: t("Choose a model"), ...rest,
});

/**
 * One model and the connection it runs on. With the catalog the model is picked from a list and the connections narrow to
 * those that run it; "Other…" (and a missing catalog) takes any id. `select.value`, `model.value` and `effort.value`
 * ("" = the model's own) are what gets saved, and `onChange` runs after one was changed.
 */
export function candidateRow(candidate, connections, bounds, { onRemove, onChange = () => {}, catalog = null }) {
  const select = el("select", { class: "input", "aria-label": t("Connection") });
  const showConnections = (offered, current) => {
    select.replaceChildren(...connectionOptions(offered, current));
    select.value = current ?? "";
  };
  const model = textInput(candidate.model ?? "", {
    "aria-label": t("Model"), maxlength: String(bounds.model_max_chars), autocomplete: "off",
  });
  const remove = el("button", { class: "btn btn-sm", type: "button", onclick: onRemove }, t("Remove"));
  const options = modelOptions(catalog, connections);
  showConnections(connections, candidate.connection);
  let picker = null;
  const effort = selectInput(candidate.effort ?? "", [""], { "aria-label": t("Effort") });
  const run = el("div", { class: "model-candidate-run" }, select, effort);
  /** The steps the chosen model has: the catalog's, or for a typed id those of the connection's tool. */
  const showEfforts = ({ keep = false } = {}) => {
    const driver = connections.find(({ name }) => name === select.value)?.driver;
    const known = options.some((option) => option.value === picker?.input.value);
    const steps = known ? effortStepsFor(catalog, picker.input.value) : catalog?.effort_steps?.[driver] ?? [];
    if (!keep && !steps.includes(effort.value)) effort.value = "";
    setSelectChoices(effort, [{ value: "", label: t("Default effort") }, ...steps.map((value) => ({ value, label: effortLabel(value) }))], { staleLabel: effortLabel });
    effort.hidden = (!steps.length && !effort.value) || !model.value.trim();
  };
  const changed = () => {
    showEfforts();
    onChange();
  };
  for (const input of [select, model]) input.addEventListener("change", changed);
  effort.addEventListener("change", onChange);
  if (!options.length) {
    showEfforts({ keep: true });
    return { node: el("div", { class: "model-candidate" }, model, run, remove), select, model, effort, remove, focus: () => model.focus() };
  }

  const runBy = (option) => connections.filter(({ name }) => option.connections.includes(name));
  const saved = options.find((option) => option.model === candidate.model && option.connections.includes(candidate.connection));
  picker = modelChooser({
    options, label: t("Model"), other: OTHER_MODEL,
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
    changed();
  });
  if (saved) showConnections(runBy(saved), candidate.connection);
  // Nothing chosen yet: the connection follows from the model.
  select.hidden = !picker.input.value;
  model.hidden = picker.input.value !== OTHER_MODEL.value;
  showEfforts({ keep: true });
  return { node: el("div", { class: "model-candidate" }, picker.node, model, run, remove), select, model, effort, remove, focus: () => picker.trigger.focus() };
}

const LEFT_OUT = [
  ["driver", t("Codex and tools that connect over ACP (Cursor, Antigravity, Grok): their own tools cannot be switched off, and the text they would read may come from others")],
  ["child", t("it runs on another computer")],
  ["bridge", t("bridge connection")],
  ["auth", t("this kind of login cannot do this")],
  ["isolation", t("the sandbox is not available on this computer")],
];

/** Why some connections are missing from the model list; null when all of them can be used. */
export function leftOutDetails(connections = []) {
  const groups = LEFT_OUT.map(([reason, text]) => [text, connections.filter((item) => !item.eligible && item.reason === reason)])
    .filter(([, items]) => items.length);
  if (!groups.length) return null;
  const total = groups.reduce((sum, [, items]) => sum + items.length, 0);
  return el("details", { class: "raw-details" },
    el("summary", {}, t`Why ${total} ${total === 1 ? "connection is" : "connections are"} not offered`),
    groups.map(([text, items]) => el("p", { class: "hint" },
      el("span", { class: "mono" }, items.map(({ name }) => name).join(", ")), t` — ${text}.`)));
}

/** The model catalog for the pickers; without it the rows take a typed id. */
export const loadModelCatalog = () => api.componentsCatalog().catch(() => null);
