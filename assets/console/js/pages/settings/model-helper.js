// One AI helper: a small job done by a model the user picks. The row says whether it is really working ("Needs a model"
// until one is picked), what is sent and what it costs, and saves every change at once.

import { el } from "../../core/dom.js";
import { field, fieldGroup, textInput } from "../../components/form.js";
import { loadRow, onOff, settingRow, stateText, switchControl } from "../../components/setting-row.js";
import { candidateRow, leftOutDetails, loadModelCatalog } from "./model-candidates.js";

/** What a helper sends and what it costs, in a line each. */
export const helperFacts = ({ sends, cost }) => el("dl", { class: "setting-facts" },
  el("dt", {}, "Sends"), el("dd", {}, sends), el("dt", {}, "Cost"), el("dd", {}, cost));

/** What is rarely needed, folded. */
export const moreOptions = (...nodes) => el("details", { class: "setting-more" }, el("summary", {}, "More options"),
  el("div", { class: "setting-more-body" }, nodes));

export const explainList = (lines) => el("ul", { class: "setting-notes" }, lines.map((text) => el("li", {}, text)));

export function activityText({ calls = 0, successes = 0, last_error: lastError = null } = {}) {
  if (!calls) return "Activity: not used yet";
  return `Activity: ${calls} ${calls === 1 ? "call" : "calls"}, ${successes} worked${lastError ? `. Last problem: ${lastError}` : ""}`;
}

/** Whole numbers only: null for anything else. */
export const wholeNumber = (raw) => (/^\d+$/.test(raw.trim()) ? Number(raw.trim()) : null);

/** `max_per_hour`, which every helper has. */
export const hourlyLimit = {
  key: "max_per_hour",
  label: "Hourly limit",
  hint: ({ min, max }) => `Calls in an hour, ${min} to ${max}.`,
  isValid: (value, { min, max }) => value >= min && value <= max,
  error: ({ min, max }) => `Hourly limit: enter a whole number from ${min} to ${max}.`,
};

/**
 * @param {object} copy
 * @param {string} copy.title
 * @param {string} copy.description what happens, in one line
 * @param {string} copy.sends
 * @param {string} copy.cost
 * @param {string[]} copy.explain what only matters once
 * @param {Array<typeof hourlyLimit>} [copy.numbers] the number settings, with their key in the API
 * @param {(save: (patch: object) => Promise<void>) => { node: Node, sync: (data: object) => void }} [copy.extra] settings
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
  let open = false;
  let saving = false;
  let again = false;
  let patch = {};

  const rowsBox = el("div", { class: "model-candidates" });
  const models = [];
  const add = el("button", { class: "btn btn-sm", type: "button", onclick: () => addModel({ connection: canRun[0]?.name ?? "", model: "" }).focus() }, "Add a backup model");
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
          candidates: models.filter(isChosen).map((item) => ({ connection: item.select.value, model: item.model.value.trim() })),
        }) };
        if (!again) row.setNote("Saved.");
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
    open = on;
    await save();
    // The switch gives its place to "Choose a model", so the focus goes on to the choice itself.
    if (on && !data.candidates?.length) models[0]?.focus();
  };

  const extra = copy.extra?.(save);

  function draw() {
    extra?.sync(data);
    const needsModel = data.enabled && !(data.candidates ?? []).length;
    activity.textContent = activityText(data.counters);
    row.showPanel(needsModel ? open : data.enabled);
    if (!needsModel) {
      const control = switchControl({ label: copy.title, checked: data.enabled === true, onChange: turn });
      const hadFocus = row.querySelector("button") === document.activeElement;
      row.setSide(onOff(data.enabled), control);
      if (hadFocus) control.focus();
      return;
    }
    const choose = el("button", {
      class: open ? "btn" : "btn btn-primary", type: "button", "aria-expanded": String(open),
      onclick: () => {
        open = !open;
        draw();
        if (open) models[0].focus();
      },
    }, open ? "Close" : "Choose a model");
    row.setSide(stateText("Needs a model", "warning"),
      el("button", { class: "btn btn-quiet", type: "button", onclick: () => turn(false) }, "Turn off"), choose);
  }

  for (const candidate of data.candidates ?? []) addModel(candidate);
  if (!models.length) addModel({ connection: canRun[0]?.name ?? "", model: "" });
  row.setPanel(
    fieldGroup("Model", rowsBox),
    canRun.length ? add : el("p", { class: "setting-row-description" }, "No connection on this computer can do this yet. ",
      el("a", { href: "#/providers" }, "Connect Claude Code or an API key"), "."),
    extra?.node,
    helperFacts(copy),
    moreOptions(
      el("div", { class: "form-numbers" }, numbers.map(({ label, input, hint, bounds: range }) => field(label, input, {
        hint: el("span", { class: "hint" }, hint(range)),
      }))),
      activity, explainList(copy.explain), leftOutDetails(connections)));
  draw();
}
