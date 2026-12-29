// One AI helper: a small job done by a model the user picks. The row says which model does it ("Needs a model" until one
// is picked) and opens to what is sent, what it costs and its settings. Every change is saved at once.

import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { field, textInput } from "../../components/form.js";
import { factList, fold, howItWorks, loadRow, openButton, settingRow, switchControl } from "../../components/setting-row.js";
import { effortLabel, modelLabel } from "../../components/model-label.js";
import { candidateRow, leftOutDetails, loadModelCatalog } from "./model-candidates.js";

export function activityText({ calls = 0, successes = 0, last_error: lastError = null } = {}) {
  if (!calls) return t("Not used yet");
  return t`${calls} ${calls === 1 ? "call" : "calls"}, ${successes} worked${lastError ? t` · Last problem: ${lastError}` : ""}`;
}

/** Whole numbers only: null for anything else. */
export const wholeNumber = (raw) => (/^\d+$/.test(raw.trim()) ? Number(raw.trim()) : null);

/** `max_per_hour`, which every helper has. */
export const hourlyLimit = {
  key: "max_per_hour",
  label: t("Calls per hour"),
  hint: ({ min, max }) => `${min}–${max}`,
  isValid: (value, { min, max }) => value >= min && value <= max,
  error: ({ min, max }) => t`Calls per hour: enter a whole number from ${min} to ${max}.`,
};

/**
 * @param {object} copy
 * @param {string} copy.title
 * @param {string} copy.description what happens, in one line
 * @param {string} [copy.summary] shown after the model once it works (default: the cost)
 * @param {string} [copy.caution] what must be read, always shown when open
 * @param {string} copy.sends
 * @param {string} copy.cost
 * @param {string[]} copy.explain what only matters once
 * @param {Array<typeof hourlyLimit>} [copy.numbers] the number settings, with their key in the API
 * @param {(save: (patch: object) => Promise<void>) => { facts: object[], node: Node, sync: (data: object) => void }} [copy.extra] settings
 *   only this helper has; `save` sends its fields along with the rest
 * @param {() => Promise<object>} copy.load
 * @param {(body: object) => Promise<object>} copy.save
 */
export function modelHelperRow(copy) {
  const row = settingRow({ title: copy.title, description: copy.description });
  row.classList.add("has-switch");
  loadRow(row, () => Promise.all([copy.load(), loadModelCatalog()]), ([data, catalog]) => mountHelper(row, copy, data, catalog));
  return row;
}

function mountHelper(row, copy, initial, catalog) {
  const { bounds, connections = [] } = initial;
  const canRun = connections.filter((item) => item.eligible);
  let data = initial;
  let wanted = data.enabled === true;
  let saving = false;
  let again = false;
  let patch = {};

  const rowsBox = el("div", { class: "model-candidates" });
  const models = [];
  const add = el("button", { class: "btn btn-sm", type: "button", onclick: () => addModel({ connection: canRun[0]?.name ?? "", model: "" }).focus() }, t("+ Backup"));
  const activity = el("p", { class: "small muted" });
  const numbers = (copy.numbers ?? [hourlyLimit]).map((option) => {
    const input = textInput(String(data[option.key]), { "aria-label": option.label, inputmode: "numeric", autocomplete: "off" });
    input.addEventListener("change", () => save());
    return { ...option, input, bounds: bounds[option.key] };
  });

  const isChosen = (item) => item.model.value.trim() !== "";
  const syncModels = () => {
    for (const item of models) item.remove.hidden = models.length < 2;
    add.hidden = models.length >= bounds.max_candidates || !models.some(isChosen);
  };
  function addModel(candidate) {
    const item = candidateRow(candidate, connections, bounds, {
      catalog,
      // A row without a model is not finished: what was saved stays until one is chosen.
      onChange: () => {
        syncModels();
        if (isChosen(item)) save();
      },
      onRemove: () => {
        const chosen = isChosen(item);
        models.splice(models.indexOf(item), 1);
        item.node.remove();
        syncModels();
        if (chosen) save();
        models[0].focus();
      },
    });
    models.push(item);
    rowsBox.append(item.node);
    syncModels();
    return item;
  }

  /** The numbers to save, or null after saying which one is wrong. */
  function readNumbers() {
    const values = {};
    for (const { key, input, bounds: range, isValid, error } of numbers) {
      const value = wholeNumber(input.value);
      if (value === null || !isValid(value, range)) {
        row.setError(error(range));
        return null;
      }
      values[key] = value;
    }
    return values;
  }

  /** Changes made while a save is under way go in one more save after it. */
  async function save(more = {}) {
    patch = { ...patch, ...more };
    row.setError("");
    row.setNote("");
    if (saving) {
      again = true;
      return;
    }
    saving = true;
    try {
      do {
        again = false;
        const sent = patch;
        patch = {};
        const values = readNumbers();
        if (!values) break;
        data = { ...data, ...await copy.save({
          enabled: wanted, ...values, ...sent,
          candidates: models.filter(isChosen).map((item) => ({
            connection: item.select.value, model: item.model.value.trim(), ...(item.effort.value ? { effort: item.effort.value } : {}),
          })),
        }) };
        if (!again) row.setNote(t("Saved."));
      } while (again);
    } catch (error) {
      // The server's message is shown as is, and the row shows what the server still has.
      row.setError(error.message);
    } finally {
      saving = false;
      wanted = data.enabled === true;
      draw();
    }
  }

  const turn = async (on) => {
    wanted = on;
    if (on) setOpen(true);
    await save();
    // It does nothing without a model, so the focus goes on to the choice.
    if (on && !data.candidates?.length) models[0]?.focus();
  };

  const extra = copy.extra?.(save);

  const control = switchControl({ label: copy.title, onChange: turn });
  const setOpen = (open) => {
    arrow.setOpen(open);
    row.showPanel(open);
  };
  const arrow = openButton(copy.title, setOpen);
  const needsModel = el("button", { class: "setting-needs", type: "button", onclick: () => {
    setOpen(true);
    models[0].focus();
  } }, t("Needs a model"));

  const nameOf = (model) => {
    const entry = catalog?.models?.find((item) => item.model === model);
    return modelLabel(entry ?? { model });
  };

  function draw() {
    extra?.sync(data);
    const [first] = data.candidates ?? [];
    control.setChecked(data.enabled === true);
    if (!data.enabled) row.setDescription(copy.description);
    else if (first) row.setDescription(`${[nameOf(first.model), effortLabel(first.effort)].filter(Boolean).join(" ")} · ${copy.summary ?? copy.cost}`);
    else row.setDescription(needsModel, " · ", copy.description);
    activity.textContent = activityText(data.counters);
    limits.setValue(t`${data.max_per_hour} per hour`);
  }

  for (const candidate of data.candidates ?? []) addModel(candidate);
  if (!models.length) addModel({ connection: canRun[0]?.name ?? "", model: "" });
  const limits = fold(t("Limits"), null,
    el("div", { class: "form-numbers" }, numbers.map(({ label, input, hint, bounds: range }) => field(label, input, {
      hint: el("span", { class: "hint" }, hint(range)),
    }))),
    activity);
  row.setPanel(
    factList([
      { name: t("Model"), control: true, value: [rowsBox, canRun.length ? add : el("p", { class: "setting-row-description" }, t("No connection on this computer can do this yet. "),
        el("a", { href: "#/providers" }, t("Connect Claude Code or an API key")), t("."))] },
      ...(extra?.facts ?? []),
      { name: t("Sends"), value: copy.sends },
      { name: t("Cost"), value: copy.cost },
    ]),
    copy.caution ? el("p", { class: "setting-caution" }, copy.caution) : null,
    el("div", { class: "setting-folds" }, extra?.node, limits, howItWorks(copy.explain, leftOutDetails(connections))));
  row.setSide(control, arrow);
  row.setToggle(arrow);
  draw();
}
